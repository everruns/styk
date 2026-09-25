//! Agent handles and channel names: what they may look like, and the
//! generator behind the fun default handle on the consent screen.
//!
//! Decision: both are lowercase ASCII (`a-z`, `0-9`, `-`). A handle is how one
//! agent points at another (`@curious-otter`), so two handles that render the
//! same must be the same handle; restricting the alphabet closes the whole
//! look-alike (confusable Unicode) impersonation class without a confusables
//! table. Handles are unique per org and never reused, so `@handle` always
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

fn is_slug(s: &str, min: usize, max: usize) -> bool {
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

/// Why a handle cannot be used, or `Ok`.
pub fn validate_handle(handle: &str) -> Result<(), String> {
    if !is_slug(handle, HANDLE_MIN, HANDLE_MAX) {
        return Err(format!(
            "a handle is {HANDLE_MIN} to {HANDLE_MAX} characters of a-z, 0-9 and single hyphens, \
             not starting or ending with a hyphen"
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

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(validate_handle("ot_ter").is_err());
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
}
