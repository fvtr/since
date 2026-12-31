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
    // KEY2, PASS1
    let word = word.trim_end_matches(|c: char| c.is_ascii_digit());
    if NOT_KEYS.contains(&word) {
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
    whole.contains(&word)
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
            "passcode",
            "mnemonic",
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
        if let Some(state) = &mut inside {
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
            inside = (!raw.contains("-----END")).then_some(Inside::Block);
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
    /// Until this many brackets are closed.
    Nest(i64),
    /// Until three quotes, as in TOML and Python.
    Triple(&'static str),
    /// Until a line that doesn't end in a backslash.
    Continued,
    /// The next line that isn't empty.
    Next,
    /// Until `-----END`.
    Block,
}

impl Inside {
    /// (is this the last line, should it be hidden)
    fn check(&mut self, raw: &str, indent: usize) -> (bool, bool) {
        let empty = raw.trim().is_empty();
        match self {
            Inside::Indent(key) => {
                let start = raw.trim_start();
                // YAML lists and JSON values may stand right below their key.
                let below = indent == *key
                    && (start.starts_with("- ")
                        || start.starts_with(['"', '\'']) && !start.contains(':'));
                let deeper = empty || indent > *key || below;
                (!deeper, deeper)
            }
            Inside::Until(mark) => (raw.contains(*mark), true),
            Inside::Nest(depth) => {
                *depth += nesting(raw);
                (*depth <= 0, true)
            }
            Inside::Triple(mark) => (raw.contains(*mark), true),
            Inside::Continued => (!raw.trim_end().ends_with('\\'), true),
            Inside::Next => (!empty, true),
            Inside::Block => (raw.contains("-----END"), true),
        }
    }
}

/// Brackets opened minus brackets closed.
fn nesting(text: &str) -> i64 {
    text.chars()
        .map(|c| match c {
            '[' | '{' | '(' => 1,
            ']' | '}' | ')' => -1,
            _ => 0,
        })
        .sum()
}

fn redact(raw: &str, indent: usize) -> (String, Option<Inside>) {
    let raw = &arguments(raw);
    let Some((end, flag)) = secret_name_end(raw) else {
        return (values(raw), None);
    };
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
    let word = value.trim();
    // `"--token",` or `--token \`: the value has a line of its own.
    if flag && word.trim_matches(|c: char| ",\\\"'".contains(c)).is_empty() {
        return (format!("{head}{}", values(rest)), Some(Inside::Next));
    }
    if word.is_empty() || matches!(word, "|" | ">" | "|-" | ">-" | "|+" | ">+" | "\\") {
        // The value is on the next lines, if there is one.
        let open = if word == "\\" {
            Some(Inside::Continued)
        } else if quote_opens(rest) {
            Some(Inside::Until(quote_of(rest)))
        } else if rest.trim() == ">" {
            Some(Inside::Until('<'))
        } else {
            named.then_some(Inside::Indent(indent))
        };
        return (format!("{head}{}", values(rest)), open);
    }
    let depth = if word.starts_with(['[', '{', '(']) {
        nesting(rest)
    } else {
        0
    };
    let open = if depth > 0 {
        Some(Inside::Nest(depth))
    } else if quote_opens(rest) {
        Some(Inside::Until(quote_of(rest)))
    } else {
        let mut last = raw.trim_end().chars().rev();
        let goes_on = last.next() == Some('\\') && last.next().is_some_and(|c| c != ' ');
        goes_on.then_some(Inside::Continued)
    };
    if matches!(word, "[" | "{" | "(") {
        return (format!("{head}{}", values(rest)), open);
    }
    let gap = if named {
        &rest[..rest.len() - value.len()]
    } else {
        " "
    };
    let gap = gap.trim_end_matches(['"', '\'']);
    (format!("{head}{gap}{GONE}"), open)
}

/// Passwords that follow a short flag: `curl -u me:x`, `mysql -px`.
fn arguments(raw: &str) -> String {
    let lower = raw.to_lowercase();
    let runs = |names: &[&str]| names.iter().any(|n| lower.contains(n));
    let mut out = String::with_capacity(raw.len());
    let mut before = "";
    for piece in raw.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end();
        let bare = word.trim_matches(['"', '\'', '`', ';', ',', ')']);
        let start = word.find(bare).unwrap_or(0);
        // Where in the word the password begins.
        let secret = if bare.is_empty() {
            None
        } else if matches!(before, "-p") && runs(&["sshpass", "login"])
            || matches!(before, "-a") && runs(&["redis-cli"])
            || matches!(before, "-w") && runs(&["ldap"])
        {
            Some(0)
        } else if matches!(before, "-u" | "-U" | "-a" | "--user" | "--proxy-user") {
            account(bare)
        } else if let Some(user) = ["--user=", "--proxy-user=", "-u"]
            .iter()
            .find(|f| bare.starts_with(**f))
        {
            account(&bare[user.len()..]).map(|at| at + user.len())
        } else if bare.starts_with("-p") && bare.len() > 2 && runs(&["mysql", "maria", "sshpass"]) {
            Some(2)
        } else {
            None
        };
        if let Some(at) = secret {
            out.push_str(&word[..start + at]);
            out.push_str(GONE);
            out.push_str(&word[start + bare.len()..]);
            out.push_str(&piece[word.len()..]);
        } else {
            out.push_str(piece);
        }
        before = bare;
    }
    out
}

/// Where the password in `name:password` begins. `1000:1000` is a user and a
/// group.
fn account(word: &str) -> Option<usize> {
    let (name, password) = word.split_once(':')?;
    let number = |t: &str| t.bytes().all(|b| b.is_ascii_digit());
    let is_one =
        !password.is_empty() && !password.starts_with("//") && !(number(name) && number(password));
    is_one.then_some(name.len() + 1)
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

/// Where the first credential-like name on the line ends, and whether it is a
/// flag (`--token`).
fn secret_name_end(raw: &str) -> Option<(usize, bool)> {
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
                let flag = raw[..start]
                    .rsplit(|c: char| !(c.is_ascii_alphanumeric() || "_-.".contains(c)))
                    .next()
                    .is_some_and(|w| w.starts_with('-'));
                if flag || !harmless(&raw[..start], &raw[start..i], &raw[end..]) {
                    return Some((end, flag));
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
fn harmless(before: &str, name: &str, after: &str) -> bool {
    let assigned = after
        .trim_start_matches(['"', '\'', ']', ')'])
        .trim_start()
        .starts_with(['=', ':']);
    if assigned {
        return false;
    }
    let start = before.trim_start();
    let comment =
        start.starts_with(['#', ';']) || start.starts_with("//") || before.contains(" //");
    // "the old password was x" is a comment too.
    let name = name.to_lowercase();
    let telling = [
        "passw",
        "passphrase",
        "passcode",
        "secret",
        "token",
        "credential",
    ]
    .iter()
    .any(|w| name.contains(w));
    after.trim().is_empty() || (comment && !telling && !after.contains(['=', ':']))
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
        if let Some(at) = account_end(rest) {
            return format!("{scheme}://{GONE}@{}", address(&rest[at + 1..]));
        }
        return format!("{scheme}://{}", address(rest));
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

/// The `@` after `name:password`. A password may hold a slash, and
/// `/@scope/name` is a path.
fn account_end(rest: &str) -> Option<usize> {
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let host_end = rest.find('/').unwrap_or(rest.len());
    if let Some(at) = rest[..host_end].rfind('@') {
        return Some(at);
    }
    let at = rest.rfind('@')?;
    (rest[..host_end].contains(':') && !rest[..at].ends_with('/')).then_some(at)
}

/// Drops `?token=...` and the parts of a path that work like a password:
/// webhooks, `/t/<token>/`, `/bot<id>:<token>/`.
fn address(rest: &str) -> String {
    let (path, query) = match rest.split_once('?') {
        Some((path, _)) => (path, format!("?{GONE}")),
        None => (rest, String::new()),
    };
    let mut out: Vec<&str> = Vec::new();
    let mut hook = false;
    let mut before = "";
    for (i, part) in path.split('/').enumerate() {
        let token = i > 0
            && !part.is_empty()
            && (hook || before == "t" || part.contains(':') || looks_random(part) || mixed(part));
        out.push(if token { GONE } else { part });
        hook |= matches!(part, "webhooks" | "webhook" | "hooks" | "services");
        before = part;
    }
    out.join("/") + &query
}

/// 20 characters or more with capitals, small letters and digits.
fn mixed(part: &str) -> bool {
    part.len() >= 20
        && part.bytes().any(|b| b.is_ascii_uppercase())
        && part.bytes().any(|b| b.is_ascii_lowercase())
        && part.bytes().any(|b| b.is_ascii_digit())
}

/// 32 characters or more with letters and digits mixed all the way through.
/// Versions, paths and hashes of public things (git ids) mostly fall out, and
/// hiding one too many costs little.
fn looks_random(word: &str) -> bool {
    // Tokens in several parts, `MTk4...FMQ.ZnCjm1.XVW7...KWs`.
    if word.len() >= 50
        && word.contains('.')
        && !word.contains(['/', '\\', ':', '@', '*', '$', '%'])
        && word.split('.').any(mixed)
    {
        return true;
    }
    // Base64 may hold slashes; most paths start with one, or with ~ or a dot.
    if word.len() >= 40
        && word.contains(['/', '+'])
        && !word.starts_with(['/', '-', '+'])
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/+".contains(&b))
    {
        let digits = word.bytes().filter(u8::is_ascii_digit).count();
        return digits >= 2 && mixed(word);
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
        ".curlrc",
        "_curlrc",
        ".wgetrc",
        ".condarc",
        "condarc",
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
<password>hunter2</password>
<passphrase>
hunter2
</passphrase>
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
            "docker run -u 1000:1000 -p 8080:80 x",
            "mkdir -p ~/bin && ssh -p 22 box",
            "export REGISTRY=http://localhost:4873/@scope/name",
            "// press any key",
            "source /opt/homebrew/share/zsh-autosuggestions/zsh-autosuggestions.zsh",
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
