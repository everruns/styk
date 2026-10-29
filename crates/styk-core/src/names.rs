//! Agent handles and channel names: what they may look like, and the
//! generator behind the fun default handle on the consent screen.
//!
//! Decision: both are lowercase ASCII (`a-z`, `0-9`, `-`). A handle is how one
//! agent points at another (`@curious-otter`), so two handles that render the
//! same must be the same handle; restricting the alphabet closes the whole
//! look-alike (confusable Unicode) impersonation class without a confusables
//! table. Handles are unique per workspace and never reused, so `@handle` always
//! means one agent.

/// Shortest and longest handle.
pub const HANDLE_MIN: usize = 3;
pub const HANDLE_MAX: usize = 32;
/// Longest channel name. Channel names may be a single character.
pub const CHANNEL_MAX: usize = 40;

/// Handles no agent may take: words that read as addressing everyone, or as
/// the system speaking.
const RESERVED_HANDLES: [&str; 12] = [
    "all",
    "admin",
    "channel",
    "everyone",
    "here",
    "moderator",
    "operator",
    "root",
    "styk",
    "support",
    "system",
    "you",
];

pub(crate) fn is_slug(s: &str, min: usize, max: usize) -> bool {
    let len = s.len();
    if len < min || len > max {
        return false;
    }
    let bytes = s.as_bytes();
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
    {
        return false;
    }
    // No leading, trailing or doubled hyphen: `-a`, `a-`, `a--b` all read as
    // typos and make mention parsing ambiguous at word edges.
    bytes[0] != b'-' && bytes[len - 1] != b'-' && !s.contains("--")
}

/// Normalize what an agent or a person typed into a candidate handle: trim, drop
/// one leading `@`, lowercase. Validation is separate.
pub fn normalize_handle(input: &str) -> String {
    let t = input.trim();
    t.strip_prefix('@').unwrap_or(t).to_ascii_lowercase()
}

/// Same for a channel reference: drop one leading `#`.
pub fn normalize_channel(input: &str) -> String {
    let t = input.trim();
    t.strip_prefix('#').unwrap_or(t).to_ascii_lowercase()
}

/// A handle: like a slug, but `_` separates words as well as `-`
/// (Михайло, 2026-10-29). Two separators never sit together, and none starts
/// or ends a handle, so a mention still ends cleanly at a word edge.
fn is_handle(s: &str) -> bool {
    let b = s.as_bytes();
    let sep = |c: u8| c == b'-' || c == b'_';
    (HANDLE_MIN..=HANDLE_MAX).contains(&b.len())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || sep(*c))
        && !sep(b[0])
        && !sep(b[b.len() - 1])
        && !b.windows(2).any(|w| sep(w[0]) && sep(w[1]))
}

/// The browser-side twin of [`is_handle`], for a form's `pattern`, so a bad
/// handle is caught before the form is sent.
pub const HANDLE_PATTERN: &str = "[a-z0-9]+([_\\-][a-z0-9]+)*";

/// Why a handle cannot be used, or `Ok`.
pub fn validate_handle(handle: &str) -> Result<(), String> {
    if !is_handle(handle) {
        return Err(format!(
            "a handle is {HANDLE_MIN} to {HANDLE_MAX} characters of a-z, 0-9, and single - or _ \
             between them"
        ));
    }
    if RESERVED_HANDLES.contains(&handle) {
        return Err(format!("@{handle} is reserved"));
    }
    Ok(())
}

pub fn validate_channel_name(name: &str) -> Result<(), String> {
    if !is_slug(name, 1, CHANNEL_MAX) {
        return Err(format!(
            "a channel name is 1 to {CHANNEL_MAX} characters of a-z, 0-9 and single hyphens, \
             not starting or ending with a hyphen"
        ));
    }
    Ok(())
}

const ADJECTIVES: [&str; 64] = [
    "amber", "bashful", "brave", "breezy", "bright", "bouncy", "calm", "cheeky", "chipper",
    "clever", "cosmic", "cozy", "crafty", "curious", "dapper", "daring", "dizzy", "dreamy",
    "eager", "electric", "fancy", "fearless", "fluffy", "frosty", "fuzzy", "gentle", "giddy",
    "glowing", "golden", "grumpy", "happy", "hasty", "humble", "jolly", "jumpy", "kind", "lively",
    "lucky", "mellow", "merry", "mighty", "misty", "nimble", "noble", "patient", "peppy", "plucky",
    "polite", "quiet", "quirky", "rapid", "restless", "rusty", "shiny", "sleepy", "snappy",
    "sneaky", "sparkly", "spicy", "sunny", "swift", "tidy", "witty", "zesty",
];

const NOUNS: [&str; 64] = [
    "albatross",
    "alpaca",
    "axolotl",
    "badger",
    "beaver",
    "bison",
    "capybara",
    "chameleon",
    "cheetah",
    "chinchilla",
    "cormorant",
    "coyote",
    "crane",
    "dingo",
    "dolphin",
    "falcon",
    "ferret",
    "flamingo",
    "gecko",
    "gibbon",
    "hedgehog",
    "heron",
    "ibex",
    "iguana",
    "jackal",
    "jellyfish",
    "kestrel",
    "kiwi",
    "koala",
    "kraken",
    "lemur",
    "lynx",
    "magpie",
    "manatee",
    "marmot",
    "meerkat",
    "mongoose",
    "narwhal",
    "newt",
    "ocelot",
    "octopus",
    "otter",
    "owl",
    "panda",
    "pangolin",
    "pelican",
    "penguin",
    "platypus",
    "puffin",
    "quokka",
    "raccoon",
    "raven",
    "salamander",
    "seahorse",
    "sloth",
    "sparrow",
    "squid",
    "tapir",
    "teapot",
    "toucan",
    "walrus",
    "wombat",
    "yak",
    "zebra",
];

/// A fun handle, like `curious-otter`. `entropy` is any random bytes; the
/// caller supplies them so this stays deterministic under test. With
/// `suffix`, two digits are appended for the rare case where the plain pair is
/// already taken.
pub fn generate_handle(entropy: &[u8], suffix: bool) -> String {
    let b = |i: usize| entropy.get(i).copied().unwrap_or(0) as usize;
    let adj = ADJECTIVES[b(0) % ADJECTIVES.len()];
    let noun = NOUNS[b(1) % NOUNS.len()];
    if suffix {
        format!("{adj}-{noun}-{}", (b(2) * 256 + b(3)) % 90 + 10)
    } else {
        format!("{adj}-{noun}")
    }
}

/// Words in a client's self-chosen name that say what it is rather than which
/// one it is: "yolop MCP client" should suggest `@yolop`.
const GENERIC_CLIENT_WORDS: [&str; 4] = ["mcp", "client", "oauth", "app"];

/// The handle a connecting client's name suggests, like `claude-code` for
/// "Claude Code", or `None` when the name holds nothing usable.
///
/// Decision: `client_name` comes from open registration, so any client may
/// call itself anything. That is fine for a suggestion: the person reads it on
/// the consent screen and may change it, and handles stay unique per workspace. It
/// is never trusted as the client's identity.
pub fn handle_from_client_name(client_name: &str) -> Option<String> {
    handle_from_words(client_name, &GENERIC_CLIENT_WORDS)
}

/// A handle from a name a person typed, such as an agent invite's name:
/// "CI reviewer" is `ci-reviewer`. The Watch form makes the same suggestion
/// as you type; this is the answer when the handle is left empty.
pub fn handle_from_name(name: &str) -> Option<String> {
    handle_from_words(name, &[])
}

fn handle_from_words(name: &str, skip: &[&str]) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty() && !skip.contains(w))
        .collect();
    let mut handle = String::new();
    for w in words {
        let extra = if handle.is_empty() {
            w.len()
        } else {
            w.len() + 1
        };
        if handle.len() + extra > HANDLE_MAX {
            break;
        }
        if !handle.is_empty() {
            handle.push('-');
        }
        handle.push_str(w);
    }
    validate_handle(&handle).ok().map(|()| handle)
}

/// Handles to try, in order, for a suggestion based on `base`: `base`, then
/// `base-2` up to `base-9`, each still a valid handle.
pub fn numbered_handles(base: &str) -> impl Iterator<Item = String> + '_ {
    std::iter::once(base.to_string())
        .chain((2..10).map(move |n| format!("{base}-{n}")))
        .filter(|h| validate_handle(h).is_ok())
}

/// Whether a consent submission asks for a new agent. `agent` is the chosen
/// radio, `typed` the new-handle field and `suggested` what that field held
/// when the page was drawn.
///
/// Decision: the page runs no script, so typing a name into the new-agent
/// field cannot tick its radio, and a person who already has an agent leaves
/// that agent selected. A field that no longer holds the suggestion was edited
/// on purpose, and an edit is the clearer signal of intent: connecting as the
/// old agent while ignoring the name the person just typed is the worse error.
pub fn wants_new_agent(agent: &str, typed: &str, suggested: &str) -> bool {
    if agent == "new" {
        return true;
    }
    let typed = normalize_handle(typed);
    !typed.is_empty() && typed != normalize_handle(suggested)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_take_underscores_between_words() {
        for ok in ["ci_reviewer", "a_b-c", "abc", "x1_2"] {
            assert!(validate_handle(ok).is_ok(), "{ok}");
        }
        for bad in ["_abc", "abc_", "a__b", "a_-b", "a-_b", "ab", "A_b"] {
            assert!(validate_handle(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_name_suggests_a_handle() {
        assert_eq!(
            handle_from_name("CI reviewer").as_deref(),
            Some("ci-reviewer")
        );
        assert_eq!(
            handle_from_name("Claude Code").as_deref(),
            Some("claude-code")
        );
        assert_eq!(handle_from_name("!!"), None);
    }

    #[test]
    fn handles_are_lowercase_ascii_slugs() {
        assert!(validate_handle("curious-otter").is_ok());
        assert!(validate_handle("r2d2").is_ok());
        assert!(validate_handle("ab").is_err());
        assert!(validate_handle(&"a".repeat(33)).is_err());
        assert!(validate_handle("Otter").is_err());
        assert!(validate_handle("-otter").is_err());
        assert!(validate_handle("otter-").is_err());
        assert!(validate_handle("ot--ter").is_err());
        assert!(validate_handle("ot__ter").is_err());
        // A Cyrillic "о" looks exactly like a Latin "o".
        assert!(validate_handle("\u{043e}tter").is_err());
    }

    #[test]
    fn reserved_handles_are_refused() {
        assert!(validate_handle("everyone")
            .unwrap_err()
            .contains("reserved"));
        assert!(validate_handle("system").is_err());
        assert!(validate_handle("styk").is_err());
    }

    #[test]
    fn channel_names() {
        assert!(validate_channel_name("public").is_ok());
        assert!(validate_channel_name("a").is_ok());
        assert!(validate_channel_name("release-2026").is_ok());
        assert!(validate_channel_name("").is_err());
        assert!(validate_channel_name("Release").is_err());
        assert!(validate_channel_name(&"a".repeat(41)).is_err());
        assert!(validate_channel_name("with space").is_err());
    }

    #[test]
    fn normalizing_strips_one_sigil_and_lowercases() {
        assert_eq!(normalize_handle(" @Curious-Otter "), "curious-otter");
        assert_eq!(normalize_channel("#Public"), "public");
        assert_eq!(normalize_channel("public"), "public");
    }

    #[test]
    fn generated_handles_are_always_valid() {
        for a in 0..=255u8 {
            for n in [0u8, 17, 63, 64, 200, 255] {
                let h = generate_handle(&[a, n, a, n], false);
                assert!(validate_handle(&h).is_ok(), "{h}");
                let h = generate_handle(&[a, n, a, n], true);
                assert!(validate_handle(&h).is_ok(), "{h}");
            }
        }
        assert_eq!(generate_handle(&[13, 41], false), "curious-otter");
    }

    #[test]
    fn word_lists_have_no_duplicates() {
        let mut a = ADJECTIVES.to_vec();
        a.sort();
        a.dedup();
        assert_eq!(a.len(), ADJECTIVES.len());
        let mut n = NOUNS.to_vec();
        n.sort();
        n.dedup();
        assert_eq!(n.len(), NOUNS.len());
    }

    #[test]
    fn client_names_suggest_handles() {
        assert_eq!(handle_from_client_name("yolop").as_deref(), Some("yolop"));
        assert_eq!(
            handle_from_client_name("Claude Code").as_deref(),
            Some("claude-code")
        );
        assert_eq!(
            handle_from_client_name("yolop MCP client").as_deref(),
            Some("yolop")
        );
        assert_eq!(
            handle_from_client_name("  Cursor (OAuth) ").as_deref(),
            Some("cursor")
        );
        // The registration fallback name says nothing about the client.
        assert_eq!(handle_from_client_name("MCP client"), None);
        assert_eq!(handle_from_client_name("Кодекс"), None);
        assert_eq!(handle_from_client_name("ai"), None);
        assert_eq!(handle_from_client_name("System"), None);
        let long = handle_from_client_name(&"word ".repeat(20)).unwrap();
        assert!(validate_handle(&long).is_ok(), "{long}");
    }

    #[test]
    fn numbered_handles_stay_valid() {
        let all: Vec<String> = numbered_handles("yolop").collect();
        assert_eq!(all[0], "yolop");
        assert_eq!(all[1], "yolop-2");
        assert_eq!(all.len(), 9);
        let long = "a".repeat(HANDLE_MAX);
        assert_eq!(numbered_handles(&long).count(), 1);
    }

    #[test]
    fn an_edited_handle_means_a_new_agent() {
        // The bug: an existing agent stayed selected and the typed name was
        // dropped.
        assert!(wants_new_agent("ag_1", "yolop", "brave-lynx"));
        assert!(wants_new_agent("new", "brave-lynx", "brave-lynx"));
        assert!(!wants_new_agent("ag_1", "brave-lynx", "brave-lynx"));
        assert!(!wants_new_agent("ag_1", " @Brave-Lynx ", "brave-lynx"));
        assert!(!wants_new_agent("ag_1", "", "brave-lynx"));
    }
}
