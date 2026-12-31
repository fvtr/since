//! Keeps secrets out of snapshots and out of every kind of output.
//!
//! Two nets. Config text goes through [`text`] before it is stored or
//! compared, so a password never reaches the snapshot. Everything printed goes
//! through [`line`] once more.

const GONE: &str = "[redacted]";

/// Words that never stand for a credential although they end in "key".
const NOT_KEYS: &[&str] = &[
    "bindkey",
    "hotkey",
    "monkey",
    "turkey",
    "hockey",
    "jockey",
    "donkey",
    "whiskey",
    "sshkey",
    "publickey",
    "pubkey",
    "keybindings",
    "keyboard",
    "tokenizer",
    "tokenize",
    "author",
];

/// Does this name (a variable, a JSON key) usually hold a credential?
pub fn is_secret_name(name: &str) -> bool {
    let word = name.to_lowercase();
    if NOT_KEYS.contains(&word.as_str()) {
        return false;
    }
    let whole = [
        "key",
        "pass",
        "pat",
        "auth",
        "pwd",
        "pw",
        "bearer",
        "cookie",
        "sid",
        "psk",
        "keys",
        "authorization",
        "otp",
        "pin",
        "creds",
        "cred",
    ];
    whole.contains(&word.as_str())
        || word.ends_with("key")
        || word.ends_with("pass")
        || [
            "token",
            "secret",
            "passw",
            "passphrase",
            "credential",
            "apikey",
            "privatekey",
            "accesskey",
            "authkey",
            "cookie",
        ]
        .iter()
        .any(|s| word.contains(s))
}

/// Redacts a whole config, following values that go on over several lines.
pub fn text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut inside: Option<Inside> = None;
    for raw in input.lines() {
        let indent = raw.len() - raw.trim_start().len();
        if let Some(state) = &inside {
            let (over, hide) = state.check(raw, indent);
            if over {
                inside = None;
            }
            if hide {
                if !raw.trim().is_empty() {
                    out.push_str(&raw[..indent]);
                    out.push_str(GONE);
                }
                out.push('\n');
                continue;
            }
        }
        if raw.contains("-----BEGIN") && raw.contains("PRIVATE KEY") {
            inside = Some(Inside::Block);
            out.push_str("[private key]\n");
            continue;
        }
        let (shown, open) = redact(raw, indent);
        inside = open;
        out.push_str(&shown);
        out.push('\n');
    }
    out
}

/// Redacts one line on its own.
pub fn line(input: &str) -> String {
    redact(input, 0).0
}

enum Inside {
    /// Until a line that is not indented deeper than the key.
    Indent(usize),
    /// Until this closing mark.
    Until(char),
    /// Until three quotes, as in TOML and Python.
    Triple(&'static str),
    /// Until `-----END`.
    Block,
}

impl Inside {
    /// (is this the last line, should it be hidden)
    fn check(&self, raw: &str, indent: usize) -> (bool, bool) {
        match self {
            Inside::Indent(key) => {
                let deeper = raw.trim().is_empty() || indent > *key;
                (!deeper, deeper)
            }
            Inside::Until(mark) => (raw.contains(*mark), true),
            Inside::Triple(mark) => (raw.contains(mark), true),
            Inside::Block => (raw.contains("-----END"), true),
        }
    }
}

fn redact(raw: &str, indent: usize) -> (String, Option<Inside>) {
    if let Some(end) = secret_name_end(raw) {
        let rest = &raw[end..];
        let value = rest.trim_start_matches(|c: char| c.is_whitespace() || "=:\"'>".contains(c));
        let has_mark = rest.trim_start_matches(['"', '\'', ']']).trim_start();
        let named = has_mark.starts_with(['=', ':']);
        let head = values(&raw[..end]);
        let triple = ["\"\"\"", "'''"]
            .into_iter()
            .find(|m| rest.matches(m).count() == 1);
        if let Some(mark) = triple {
            return (format!("{head} = {GONE}"), Some(Inside::Triple(mark)));
        }
        if value.is_empty() || matches!(value.trim(), "|" | ">" | "|-" | ">-" | "[" | "{" | "\\") {
            // The value is on the next lines, if there is one.
            let open = match value.trim() {
                "[" => Some(Inside::Until(']')),
                "{" => Some(Inside::Until('}')),
                _ if quote_opens(rest) => Some(Inside::Until(quote_of(rest))),
                _ if named => Some(Inside::Indent(indent)),
                _ => None,
            };
            return (format!("{head}{}", values(rest)), open);
        }
        let open = quote_opens(rest).then(|| Inside::Until(quote_of(rest)));
        let gap = if named {
            &rest[..rest.len() - value.len()]
        } else {
            " "
        };
        let gap = gap.trim_end_matches(['"', '\'']);
        return (format!("{head}{gap}{GONE}"), open);
    }
    (values(raw), None)
}

fn quote_of(rest: &str) -> char {
    rest.trim_start_matches(|c: char| c.is_whitespace() || "=:".contains(c))
        .chars()
        .next()
        .filter(|c| "\"'".contains(*c))
        .unwrap_or('"')
}

/// `KEY="first line` with no closing quote.
fn quote_opens(rest: &str) -> bool {
    let after = rest.trim_start_matches(|c: char| c != '=' && c != ':');
    let value = after.trim_start_matches(|c: char| c.is_whitespace() || "=:".contains(c));
    match value.chars().next() {
        Some(q @ ('"' | '\'')) => value.matches(q).count() == 1,
        _ => false,
    }
}

/// Where the first credential-like name on the line ends.
fn secret_name_end(raw: &str) -> Option<usize> {
    let mut start = 0;
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i <= bytes.len() {
        let edge = i == bytes.len() || !bytes[i].is_ascii_alphanumeric();
        let camel = i > start
            && i < bytes.len()
            && bytes[i].is_ascii_uppercase()
            && bytes[i - 1].is_ascii_lowercase();
        if edge || camel {
            if i > start && is_secret_name(&raw[start..i]) {
                // Take the rest of the name along: TOKEN_FILE, key_id.
                let mut end = i;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || b"_-.".contains(&bytes[end]))
                {
                    end += 1;
                }
                if !harmless(&raw[..start], &raw[end..]) {
                    return Some(end);
                }
            }
            start = if camel { i } else { i + 1 };
        }
        i += 1;
    }
    None
}

/// Prose and paths: "press any key", `~/.ssh/key.pub`. Only when nothing is
/// assigned and nothing follows.
fn harmless(before: &str, after: &str) -> bool {
    let assigned = after
        .trim_start_matches(['"', '\'', ']', ')'])
        .trim_start()
        .starts_with(['=', ':']);
    if assigned {
        return false;
    }
    let comment = before.trim_start().starts_with(['#', ';']) || before.contains("//");
    after.trim().is_empty() || (comment && !after.contains(['=', ':']))
}

/// Things that are secrets whatever they are called.
fn values(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut word = String::new();
    let stop = |c: char| c.is_whitespace() || "\"'`,;()[]{}<>=".contains(c);
    for c in raw.chars().chain(['\n']) {
        if stop(c) {
            out.push_str(&value(&word));
            word.clear();
            out.push(c);
        } else {
            word.push(c);
        }
    }
    out.pop();
    out
}

fn value(word: &str) -> String {
    // https://name:password@host
    if let Some((scheme, rest)) = word.split_once("://") {
        let host_end = rest.find('/').unwrap_or(rest.len());
        if let Some(at) = rest[..host_end].rfind('@') {
            return format!("{scheme}://{GONE}@{}", query(&rest[at + 1..]));
        }
        return format!("{scheme}://{}", query(rest));
    }
    const STARTS: &[&str] = &[
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "sk-",
        "sk_live_",
        "sk_test_",
        "rk_live_",
        "pk_live_",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxs-",
        "xapp-",
        "npm_",
        "pypi-",
        "AKIA",
        "ASIA",
        "AIza",
        "ya29.",
        "eyJ",
        "hf_",
        "dop_v1_",
        "shpat_",
        "SG.",
        "AGE-SECRET-KEY-",
        "whsec_",
        "lin_api_",
        "figd_",
        "tskey-",
    ];
    for piece in word.split([':', '/', '|', '&']) {
        if STARTS
            .iter()
            .any(|s| piece.starts_with(s) && piece.len() >= s.len() + 10)
        {
            return word.replace(piece, GONE);
        }
    }
    if looks_random(word) {
        return GONE.into();
    }
    word.to_string()
}

/// Drops `?token=...` from an address.
fn query(rest: &str) -> String {
    match rest.split_once('?') {
        Some((path, _)) => format!("{path}?{GONE}"),
        None => rest.to_string(),
    }
}

/// 32 characters or more with letters and digits mixed all the way through.
/// Versions, paths and hashes of public things (git ids) mostly fall out, and
/// hiding one too many costs little.
fn looks_random(word: &str) -> bool {
    // Tokens in several parts, `MTk4...FMQ.ZnCjm1.XVW7...KWs`.
    if word.len() >= 50 && !word.contains(['/', '\\', ':', '@', '*', '$', '%']) {
        let mixed = |p: &str| {
            p.len() >= 20
                && p.bytes().any(|b| b.is_ascii_uppercase())
                && p.bytes().any(|b| b.is_ascii_lowercase())
                && p.bytes().any(|b| b.is_ascii_digit())
        };
        if word.contains('.') && word.split('.').any(mixed) {
            return true;
        }
    }
    if word.len() < 32 || word.contains(['/', '\\', '.', ':', '@', '*', '$', '%']) {
        return false;
    }
    let parts = word.split(['-', '_']).map(str::len).max().unwrap_or(0);
    if parts < 20 {
        return false;
    }
    let digits = word.bytes().filter(u8::is_ascii_digit).count();
    let letters = word.bytes().filter(u8::is_ascii_alphabetic).count();
    let switches = word
        .as_bytes()
        .windows(2)
        .filter(|w| w[0].is_ascii_digit() != w[1].is_ascii_digit())
        .count();
    let mixed_case = word.bytes().any(|b| b.is_ascii_uppercase())
        && word.bytes().any(|b| b.is_ascii_lowercase());
    (digits >= 3 && letters >= 3 && switches >= 5) || (mixed_case && digits >= 2)
}

/// Files that hold credentials: only "it changed" is ever kept about them.
pub fn is_secret_file(path: &std::path::Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let full = path.to_string_lossy().replace('\\', "/").to_lowercase();
    const NAMES: &[&str] = &[
        ".npmrc",
        ".netrc",
        "_netrc",
        ".pypirc",
        ".pgpass",
        ".my.cnf",
        ".git-credentials",
        "auth.json",
        "hosts.yml",
        "hosts.yaml",
        ".yarnrc.yml",
        ".vault-token",
        ".boto",
        ".s3cfg",
        ".dockercfg",
        "authorized_keys",
        "shadow",
        "gshadow",
        "sudoers",
        ".pip.conf",
        "pip.conf",
        "pip.ini",
        ".mylogin.cnf",
        ".rediscli_auth",
        "kubeconfig",
        "wpa_supplicant.conf",
        "rclone.conf",
        ".envrc",
    ];
    NAMES.contains(&name.as_str())
        || name.starts_with(".env")
        || name.starts_with("id_")
        || [
            ".pem",
            ".key",
            ".p12",
            ".pfx",
            ".kdbx",
            ".ovpn",
            ".nmconnection",
        ]
        .iter()
        .any(|e| name.ends_with(e))
        || ["credential", "secret", "token", "password"]
            .iter()
            .any(|w| name.contains(w))
        || [
            "/.docker/config.json",
            "/.kube/config",
            "/.aws/",
            "/.gnupg/",
            "/wireguard/",
            "/gcloud/",
            "/.azure/",
            "/op/",
            "/system-connections/",
        ]
        .iter()
        .any(|d| full.contains(d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_secret_survives() {
        // Every one of these holds the word hunter2 or a real-looking token.
        let config = r#"
export GITHUB_TOKEN=hunter2
export API_KEY="hunter2"
set -gx NPM_TOKEN hunter2
password: hunter2
  "apiKey": "hunter2",
"client_secret" : "hunter2"
machine example.com login me password hunter2
url = https://me:hunter2@example.com/x.git
db_password = 'hunter2'
Authorization: Bearer hunter2
awsSecretAccessKey=hunter2
db:
  password: |
    hunter2
    hunter2 again
  user: me
TOKEN="
hunter2
"
keys: [
  hunter2,
]
-----BEGIN OPENSSH PRIVATE KEY-----
hunter2
-----END OPENSSH PRIVATE KEY-----
alias x='curl https://example.com/?token=hunter2'
secret_value:
  - hunter2
passwd hunter2
MY_PASSPHRASE = hunter2
alias gh='ghp_hunter2hunter2hunter2hunter2'
"#;
        let safe = text(config);
        assert!(!safe.contains("hunter2"), "{safe}");
        // And the rest is still readable.
        for kept in ["export GITHUB_TOKEN=", "  user: me", "alias x="] {
            assert!(safe.contains(kept), "{kept} missing in {safe}");
        }
    }

    #[test]
    fn ordinary_lines_stay() {
        for ordinary in [
            "export PATH=\"$HOME/.local/bin:$PATH\"",
            "bindkey '^R' history-search",
            "alias ll='ls -la'",
            "# press any key to go on",
            "author = someone",
            "plugins=(git zsh-autosuggestions)",
            "eval \"$(starship init zsh)\"",
            "[user]",
            "127.0.0.1 localhost",
            "tokenizer = fast",
            "source ~/.nvm/nvm.sh",
            "model = \"gpt-5\"",
        ] {
            assert_eq!(line(ordinary), ordinary);
        }
    }

    #[test]
    fn values_that_look_like_tokens() {
        for bad in [
            "x ghp_abcdefghij1234567890 y",
            "a=sk-ant-api03-abcdefghijk",
            "deploy AKIAIOSFODNN7EXAMPLE",
            "x 9f8a7b6c5d4e3f2a1b0c9d8e7f6a5b4c",
        ] {
            assert!(line(bad).contains(GONE), "{bad} -> {}", line(bad));
        }
        // Put together here, so that no scanner takes it for a real one.
        let parts = [
            "MTAwMDAwMDAwMDAwMDAwMDAw",
            "Gabc12",
            "aB3dE5fG7hI9jK1lM3nO5pQ7rS9",
        ];
        assert_eq!(line(&parts.join(".")), GONE);
        for fine in [
            "com.example.some.very.long.bundle.identifier.Helper2.plist",
            "2026-12-24T14:00:00-08:00",
            "/opt/homebrew/Cellar/x265/4.2/lib/libx265.216.dylib",
            "homebrew-cask-versions-and-other-long-names",
        ] {
            assert_eq!(line(fine), fine);
        }
    }

    #[test]
    fn random_text_never_panics() {
        let mut seed = 3u64;
        let bits = [
            "key", "=", ":", "\"", "'", "\n", " ", "token", "é", "|", "://", "@", "?", "[", "]",
            "TOKEN", "aB", "{", "日本",
        ];
        for _ in 0..20_000 {
            let mut s = String::new();
            for _ in 0..(crate::rng(&mut seed) % 14) {
                s.push_str(bits[(crate::rng(&mut seed) % bits.len() as u64) as usize]);
            }
            let _ = text(&s);
            let _ = line(&s);
        }
    }
}
