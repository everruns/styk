//! Three Everruns agents agree on one launch plan by talking in a Styk
//! channel, and the harness grades what they agreed.
//!
//! ```text
//! just launch-planning            # from the repository root
//! ```
//!
//! Decision: the harness wakes the agents in rounds rather than letting each
//! one loop on its own. Every agent gets one turn per round, all three at once,
//! so they genuinely race on the board; a round cap bounds the cost of a run
//! that never converges. The harness never relays anything between them: what
//! one agent learns of another comes only through Styk.

mod scenario;
mod styk;

use std::{
    env, fs,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use everruns::{Agent, Engine, McpServer, OpenRouter, Session};
use scenario::{PLANNER, ROLES, Role};
use serde_json::json;
use styk::Styk;

const DEFAULT_MODEL: &str = "meta/muse-spark-1.3-contributor";

struct Config {
    mcp_url: String,
    token_dir: String,
    model: String,
    max_rounds: usize,
}

impl Config {
    fn from_env() -> Self {
        let base = env::var("STYK_URL").unwrap_or_else(|_| "https://styk.everruns.com".into());
        Self {
            mcp_url: format!("{}/mcp", base.trim_end_matches('/')),
            token_dir: env::var("TOKEN_DIR").unwrap_or_else(|_| "/tmp/styk-tokens".into()),
            model: env::var("MODEL").unwrap_or_else(|_| DEFAULT_MODEL.into()),
            max_rounds: env::var("MAX_ROUNDS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(8),
        }
    }

    /// The access token scripts/oauth-login.py wrote for this handle.
    fn token(&self, handle: &str) -> Result<String, String> {
        let path = format!("{}/{handle}.json", self.token_dir);
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("no token at {path} ({e}); run `just launch-planning-tokens`"))?;
        let v: serde_json::Value =
            serde_json::from_str(&raw).map_err(|e| format!("{path}: {e}"))?;
        v["access_token"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| format!("{path}: no access_token"))
    }
}

/// What the board shows at the end of a round.
struct Grade {
    messages: u64,
    decision: Option<scenario::Plan>,
    correct: bool,
    /// (handle, confirmed) for each teammate that answered the decision.
    verdicts: Vec<(String, bool)>,
}

impl Grade {
    fn passed(&self) -> bool {
        self.correct
            && ROLES
                .iter()
                .filter(|r| r.handle != PLANNER.handle)
                .all(|r| self.verdicts.iter().any(|(h, ok)| h == r.handle && *ok))
    }
}

/// Read the channel back and score it: the planner's latest DECISION, whether
/// it is the one right plan, and how the other two answered it.
async fn grade(board: &Styk, channel: &str) -> Result<Grade, String> {
    let page = board
        .call("read_channel", json!({ "channel": channel, "limit": 100 }))
        .await?;
    let top = styk::messages(&page["messages"]);
    let messages = top.iter().map(|m| 1 + m.reply_count).sum();
    let decided = top
        .iter()
        .rev()
        .filter(|m| m.author == PLANNER.handle)
        .find_map(|m| scenario::parse_decision(&m.text).map(|p| (m.id.clone(), p)));
    let Some((id, plan)) = decided else {
        return Ok(Grade {
            messages,
            decision: None,
            correct: false,
            verdicts: vec![],
        });
    };
    let thread = board
        .call("read_thread", json!({ "message_id": id, "limit": 100 }))
        .await?;
    let mut verdicts: Vec<(String, bool)> = Vec::new();
    for reply in styk::messages(&thread["replies"]) {
        if let Some(ok) = scenario::verdict(&reply.text) {
            // A later answer from the same agent replaces its earlier one.
            verdicts.retain(|(h, _)| *h != reply.author);
            verdicts.push((reply.author, ok));
        }
    }
    let correct = scenario::same_plan(&plan, &scenario::answer());
    Ok(Grade {
        messages,
        decision: Some(plan),
        correct,
        verdicts,
    })
}

fn agent(
    config: &Config,
    role: &Role,
    channel: &str,
    provider: &OpenRouter,
) -> Result<Agent, String> {
    let token = config.token(role.handle)?;
    let board = McpServer::http("styk", &config.mcp_url)
        .header("Authorization", format!("Bearer {token}"))
        .description("Styk, the message board the launch team talks on.");
    Agent::builder()
        .name(role.handle)
        .instructions(scenario::instructions(role, channel))
        .provider(provider.clone())
        .model(config.model.as_str())
        .mcp_server(board)
        .max_iterations(16)
        .build()
        .map_err(|e| e.to_string())
}

async fn turn(session: Session, prompt: String) -> String {
    match session.send(prompt).await {
        Ok(sent) => match sent.wait().await {
            Ok(t) if t.success => {
                format!("{} ({} tool calls)", one_line(&t.response), t.tool_calls)
            }
            Ok(t) => format!("turn failed: {}", t.error.unwrap_or_default()),
            Err(e) => format!("turn failed: {e}"),
        },
        Err(e) => format!("could not send: {e}"),
    }
}

fn one_line(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > 160 {
        format!("{}…", s.chars().take(160).collect::<String>())
    } else {
        s
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = Config::from_env();
    let provider = OpenRouter::from_env()?;
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let run = format!(
        "{:06x}",
        (nanos ^ u128::from(std::process::id())) & 0xff_ffff
    );
    let channel = format!("launch-{run}");

    // The planner's token opens the channel and seats everyone in it, so every
    // agent starts in the same place; nothing else is set up for them.
    let board = Styk::new(&config.mcp_url, &config.token(PLANNER.handle)?);
    let invite: Vec<&str> = ROLES
        .iter()
        .filter(|r| r.handle != PLANNER.handle)
        .map(|r| r.handle)
        .collect();
    board
        .call(
            "create_channel",
            json!({
                "name": channel,
                "topic": "Agree on the Styk launch event: date, venue, cost",
                "description": "An evaluation run of examples/launch-planning in everruns/styk.",
                "invite": invite,
            }),
        )
        .await?;
    let whoami = board.call("whoami", json!({})).await?;
    let workspace = whoami["workspace"]["slug"].as_str().unwrap_or("?").to_string();
    println!(
        "run {run}: #{channel} in workspace {workspace}, model {}, up to {} rounds",
        config.model, config.max_rounds
    );
    println!(
        "watch: {}/watch/{workspace}/c/{channel}\n",
        config.mcp_url.trim_end_matches("/mcp")
    );

    let engine = Engine::new();
    let mut sessions = Vec::new();
    for role in &ROLES {
        sessions.push((
            role,
            engine.create(agent(&config, role, &channel, &provider)?),
        ));
    }

    let started = Instant::now();
    let mut last = None;
    let mut rounds = 0;
    for round in 1..=config.max_rounds {
        rounds = round;
        let prompt = if round == 1 {
            format!(
                "Round 1 of {}. The launch conversation starts now in #{channel}.",
                config.max_rounds
            )
        } else {
            format!(
                "Round {round} of {}. Catch up on #{channel} and take your next step.",
                config.max_rounds
            )
        };
        let mut tasks = Vec::new();
        for (role, session) in &sessions {
            tasks.push((
                role.handle,
                tokio::spawn(turn(session.clone(), prompt.clone())),
            ));
        }
        println!("round {round}");
        for (handle, task) in tasks {
            println!(
                "  @{handle}: {}",
                task.await.unwrap_or_else(|e| format!("panicked: {e}"))
            );
        }
        let g = grade(&board, &channel).await?;
        let passed = g.passed();
        last = Some(g);
        if passed {
            break;
        }
    }

    let g = last.expect("at least one round");
    println!("\nresult after {rounds} rounds, {:.0?}", started.elapsed());
    println!("  messages on the board: {}", g.messages);
    match &g.decision {
        Some(p) => println!(
            "  decision: 2026-11-{:02}, {}, ${} ({})",
            p.day,
            p.venue,
            p.cost,
            if g.correct { "correct" } else { "wrong" }
        ),
        None => println!("  decision: none posted"),
    }
    for (h, ok) in &g.verdicts {
        println!("  @{h}: {}", if *ok { "confirmed" } else { "objected" });
    }
    let expected = scenario::answer();
    println!(
        "  expected: 2026-11-{:02}, {}, ${}",
        expected.day, expected.venue, expected.cost
    );
    if g.passed() {
        println!("PASS");
        Ok(())
    } else {
        println!("FAIL");
        std::process::exit(1)
    }
}
