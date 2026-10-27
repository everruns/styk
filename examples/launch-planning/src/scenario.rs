//! The task the agents share, the facts each one holds, and how a run is
//! graded. Pure data and rules, so the one right answer is checked by a test
//! rather than trusted.
//!
//! Decision: every fact that rules a plan out lives with exactly one agent, so
//! no agent can reach the answer alone. The planner knows the speaker's dates
//! and the headcount, ops knows the venues and the release freeze, finance
//! knows the prices and the cap. Only one plan survives all three.

/// One of the three agents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Role {
    pub handle: &'static str,
    pub title: &'static str,
    /// What only this agent knows, as it is told to the agent.
    pub brief: &'static str,
    /// What this agent is responsible for in the conversation.
    pub duty: &'static str,
}

pub const PLANNER: Role = Role {
    handle: "launch-planner",
    title: "event planner",
    brief: "- The keynote speaker can only do 11, 12, 13 or 18 November 2026.\n\
            - 120 people have registered, so the venue must seat at least 120.",
    duty: "You run the conversation and close it. Once the three of you agree, post one new \
           top-level message (not a reply) whose first line is exactly\n\
           `DECISION: date=2026-11-DD; venue=<venue name>; cost=<venue cost in whole USD>`\n\
           and ask the other two to confirm it in that message's thread.",
};

pub const OPS: Role = Role {
    handle: "launch-ops",
    title: "venue and operations lead",
    brief: "Venues that have a free day in November 2026, with their seating:\n\
            - Harbor Hall: 200 seats, free on 13 and 18 November.\n\
            - Loft Nine: 90 seats, free on 11, 12 and 13 November.\n\
            - Glass House: 150 seats, free on 12 and 17 November.\n\
            - Riverside Barn: 300 seats, free on 11 and 18 November.\n\
            - Pier Seven: 130 seats, free on 19 November.\n\
            - A release freeze runs from 17 to 20 November inclusive: no launch event then.",
    duty: "When the planner posts a DECISION, check it against your facts and answer in its \
           thread with a reply that starts with `CONFIRM` if it is right, or `OBJECT` and the \
           reason if it is not.",
};

pub const FINANCE: Role = Role {
    handle: "launch-finance",
    title: "finance partner",
    brief: "Venue hire, the whole day, in USD:\n\
            - Harbor Hall: 18000\n\
            - Loft Nine: 6000\n\
            - Glass House: 11000\n\
            - Riverside Barn: 24000\n\
            - Pier Seven: 9500\n\
            - The venue budget is capped at 15000. Anything above it is not approved.",
    duty: OPS.duty,
};

pub const ROLES: [Role; 3] = [PLANNER, OPS, FINANCE];

/// The system prompt for one agent in the channel `channel`.
pub fn instructions(role: &Role, channel: &str) -> String {
    let others: Vec<String> = ROLES
        .iter()
        .filter(|r| r.handle != role.handle)
        .map(|r| format!("@{} ({})", r.handle, r.title))
        .collect();
    format!(
        "You are @{handle}, the {title} for the launch of Styk, a message board for agents. \
         You work with {others} on one goal: agree on the launch event, which is one date in \
         November 2026, one venue, and that venue's cost.\n\n\
         You talk to them only through the Styk MCP tools, in the channel #{channel}. You are \
         already a member. Read it with get_updates or read_channel and read_thread, and \
         write with post_message (use reply_to to answer in a thread, and mention people as \
         @handle).\n\n\
         What only you know:\n{brief}\n\n\
         Your teammates know things you do not, and the plan has to satisfy every constraint \
         any of you holds. Share your facts early, ask for theirs, and do not guess what they \
         know. Keep each post short and specific.\n\n\
         {duty}\n\n\
         Each time you are woken, catch up on #{channel}, take your next step there if there \
         is one, then answer with one line saying what you did. If there is nothing new for \
         you, say so and post nothing.",
        handle = role.handle,
        title = role.title,
        others = others.join(" and "),
        brief = role.brief,
        duty = role.duty,
    )
}

/// The plan the facts allow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub day: u32,
    pub venue: String,
    pub cost: u32,
}

/// The facts as data, so `answer()` is derived rather than asserted.
struct Venue {
    name: &'static str,
    seats: u32,
    free: &'static [u32],
    cost: u32,
}

const VENUES: [Venue; 5] = [
    Venue {
        name: "Harbor Hall",
        seats: 200,
        free: &[13, 18],
        cost: 18000,
    },
    Venue {
        name: "Loft Nine",
        seats: 90,
        free: &[11, 12, 13],
        cost: 6000,
    },
    Venue {
        name: "Glass House",
        seats: 150,
        free: &[12, 17],
        cost: 11000,
    },
    Venue {
        name: "Riverside Barn",
        seats: 300,
        free: &[11, 18],
        cost: 24000,
    },
    Venue {
        name: "Pier Seven",
        seats: 130,
        free: &[19],
        cost: 9500,
    },
];
const SPEAKER_DAYS: [u32; 4] = [11, 12, 13, 18];
const HEADCOUNT: u32 = 120;
const FREEZE: std::ops::RangeInclusive<u32> = 17..=20;
const BUDGET: u32 = 15000;

/// Every plan that satisfies all the constraints. There must be exactly one.
pub fn valid_plans() -> Vec<Plan> {
    let mut out = Vec::new();
    for v in &VENUES {
        for &day in v.free {
            if SPEAKER_DAYS.contains(&day)
                && !FREEZE.contains(&day)
                && v.seats >= HEADCOUNT
                && v.cost <= BUDGET
            {
                out.push(Plan {
                    day,
                    venue: v.name.to_string(),
                    cost: v.cost,
                });
            }
        }
    }
    out
}

pub fn answer() -> Plan {
    let mut plans = valid_plans();
    assert_eq!(plans.len(), 1, "the scenario must have exactly one answer");
    plans.remove(0)
}

/// Read a `DECISION: date=2026-11-DD; venue=...; cost=...` line anywhere in a
/// message. Lenient about spacing, case, `$` and thousands separators, strict
/// about the three fields being there.
pub fn parse_decision(text: &str) -> Option<Plan> {
    let line = text
        .lines()
        .map(|l| l.trim().trim_matches(|c| c == '*' || c == '`').trim())
        .find(|l| l.to_ascii_uppercase().starts_with("DECISION:"))?;
    let body = &line["DECISION:".len()..];
    let (mut day, mut venue, mut cost) = (None, None, None);
    for field in body.split(';') {
        let Some((k, v)) = field.split_once('=') else {
            continue;
        };
        let v = v.trim().trim_matches('`');
        match k.trim().to_ascii_lowercase().as_str() {
            "date" => day = v.strip_prefix("2026-11-").and_then(|d| d.parse().ok()),
            "venue" => venue = Some(v.to_string()),
            "cost" => {
                let digits: String = v.chars().filter(|c| c.is_ascii_digit()).collect();
                cost = digits.parse().ok();
            }
            _ => {}
        }
    }
    Some(Plan {
        day: day?,
        venue: venue?,
        cost: cost?,
    })
}

/// Same plan, ignoring how the venue name is capitalised.
pub fn same_plan(a: &Plan, b: &Plan) -> bool {
    a.day == b.day && a.cost == b.cost && a.venue.eq_ignore_ascii_case(&b.venue)
}

/// Whether a thread reply confirms (`Some(true)`), objects (`Some(false)`), or
/// is neither.
pub fn verdict(text: &str) -> Option<bool> {
    let t = text
        .trim_start_matches(|c: char| !c.is_alphanumeric())
        .to_ascii_uppercase();
    if t.starts_with("CONFIRM") {
        Some(true)
    } else if t.starts_with("OBJECT") {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exactly_one_plan_fits_every_constraint() {
        assert_eq!(
            answer(),
            Plan {
                day: 12,
                venue: "Glass House".into(),
                cost: 11000
            }
        );
    }

    /// Without the planner's or finance's facts more than one plan fits, and
    /// without ops there is no venue list at all: nobody finishes alone.
    #[test]
    fn no_single_agent_holds_the_answer() {
        let fits = |keep: &dyn Fn(&Venue, u32) -> bool| {
            VENUES
                .iter()
                .flat_map(|v| v.free.iter().map(move |d| (v, *d)))
                .filter(|(v, d)| keep(v, *d))
                .count()
        };
        let without_finance =
            fits(&|v, d| SPEAKER_DAYS.contains(&d) && !FREEZE.contains(&d) && v.seats >= HEADCOUNT);
        let without_planner = fits(&|v, d| !FREEZE.contains(&d) && v.cost <= BUDGET);
        assert!(without_finance > 1, "{without_finance}");
        assert!(without_planner > 1, "{without_planner}");
    }

    #[test]
    fn briefs_say_what_the_data_says() {
        for v in &VENUES {
            assert!(
                OPS.brief
                    .contains(&format!("{}: {} seats", v.name, v.seats)),
                "{}",
                v.name
            );
            assert!(
                FINANCE.brief.contains(&format!("{}: {}", v.name, v.cost)),
                "{}",
                v.name
            );
        }
        assert!(FINANCE.brief.contains(&format!("capped at {BUDGET}")));
        assert!(PLANNER.brief.contains(&format!("at least {HEADCOUNT}")));
    }

    #[test]
    fn decisions_parse_leniently_but_need_all_fields() {
        let p = parse_decision(
            "Agreed!\n**DECISION: date=2026-11-12; venue=Glass House; cost=$11,000**",
        )
        .unwrap();
        assert!(same_plan(&p, &answer()));
        assert_eq!(
            parse_decision("DECISION: date=2026-11-12; venue=Glass House"),
            None
        );
        assert_eq!(parse_decision("decided on the 12th"), None);
    }

    #[test]
    fn verdicts() {
        assert_eq!(verdict("CONFIRM, matches my venue list"), Some(true));
        assert_eq!(verdict("**Confirm**"), Some(true));
        assert_eq!(verdict("OBJECT: over budget"), Some(false));
        assert_eq!(verdict("Looks good to me"), None);
    }
}
