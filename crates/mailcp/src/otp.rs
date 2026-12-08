//! Finding one-time codes and sign-in / confirmation links in a message.
//! Heuristic: a candidate only counts when it appears near a word that
//! announces a code (in several languages), which keeps order numbers,
//! dates and phone numbers out.

use serde::Serialize;

const CODE_WORDS: &[&str] = &[
    "code",
    "otp",
    "passcode",
    "pass code",
    "pin",
    "one-time",
    "one time",
    "verification",
    "verify",
    "security",
    "2fa",
    "two-factor",
    "authentication",
    "login",
    "log in",
    "sign in",
    "sign-in",
    "token",
    "confirm",
    // de / fr / es / it / pt / nl
    "bestätigung",
    "bestaetigung",
    "anmelde",
    "sicherheitscode",
    "einmal",
    "kennwort",
    "vérification",
    "verification",
    "connexion",
    "código",
    "codigo",
    "verificación",
    "verifica",
    "accesso",
    "verificatie",
    "inlog",
];

const LINK_WORDS: &[&str] = &[
    "verify",
    "verification",
    "confirm",
    "magic",
    "login",
    "log-in",
    "signin",
    "sign-in",
    "sign_in",
    "auth",
    "token",
    "activate",
    "activation",
    "otp",
    "passwordless",
    "reset",
    "validate",
    "bestaetigen",
    "bestätigen",
    "anmelden",
];

const LINK_EXCLUDE: &[&str] = &[
    "unsubscribe",
    "privacy",
    "terms",
    "preferences",
    "abmelden",
    ".png",
    ".gif",
    ".jpg",
    "/track/open",
];

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Found {
    pub codes: Vec<String>,
    pub links: Vec<String>,
}

/// Lines mentioning these talk about some other number, not a login code.
const NOT_CODE: &[&str] = &[
    "postcode",
    "post code",
    "postal code",
    "zip code",
    "barcode",
    "promo",
    "discount",
    "coupon",
    "voucher",
    "gutschein",
    "rabatt",
    "tracking",
    "order number",
    "order no",
    "order #",
    "bestellnummer",
    "invoice",
    "rechnung",
    "customer number",
    "kundennummer",
    "reference number",
    "referenznummer",
];

fn has_code_word(line: &str) -> bool {
    let l = line.to_lowercase();
    if NOT_CODE.iter().any(|n| l.contains(n)) {
        return false;
    }
    CODE_WORDS.iter().any(|w| {
        if w.chars().count() > 3 {
            // longer words may sit inside compounds ("Bestätigungscode")
            return l.contains(w);
        }
        // "pin"/"otp"/"2fa" need word boundaries: not "shipping"
        l.match_indices(w).any(|(i, _)| {
            let before = l[..i].chars().next_back();
            let after = l[i + w.len()..].chars().next();
            !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
        })
    })
}

fn strip_urls(line: &str) -> String {
    line.split_whitespace()
        .filter(|w| !w.contains("://") && !w.starts_with("www.") && !w.contains('@'))
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_year(t: &str) -> bool {
    t.len() == 4 && (t.starts_with("19") || t.starts_with("20"))
}

/// Code-shaped tokens in a line: 4–8 digits (also "123 456" / "123-456"),
/// or 5–10 uppercase letters+digits mixed (e.g. "G7KD2Q", "G-482913").
fn candidates(line: &str) -> Vec<String> {
    let clean = strip_urls(line);
    let words: Vec<&str> = clean
        .split(|c: char| c.is_whitespace() || ",;:()[]{}<>\"'!?=*|".contains(c))
        .map(|w| w.trim_end_matches('.'))
        .filter(|w| !w.is_empty())
        .collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let w = words[i];
        // split groups: "123 456"
        if w.len() == 3
            && w.chars().all(|c| c.is_ascii_digit())
            && let Some(n) = words.get(i + 1)
            && n.len() == 3
            && n.chars().all(|c| c.is_ascii_digit())
        {
            out.push(format!("{w}{n}"));
            i += 2;
            continue;
        }
        let digits = w.chars().filter(char::is_ascii_digit).count();
        let letters = w.chars().filter(|c| c.is_ascii_alphabetic()).count();
        let only_code_chars = w.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        let dashes = w.matches('-').count();
        if only_code_chars && dashes <= 1 && !w.starts_with('-') && !w.ends_with('-') {
            let bare: String = w.chars().filter(|c| *c != '-').collect();
            if letters == 0 && (4..=8).contains(&digits) && !is_year(&bare) {
                // "123-456" is one code; "2026-01" is a date fragment
                if dashes == 0 || w.split('-').all(|p| p.len() >= 3) {
                    out.push(if dashes == 1 && w.split('-').all(|p| p.len() == 3) {
                        bare
                    } else {
                        w.to_string()
                    });
                }
            } else if digits >= 1
                && letters >= 1
                && (5..=10).contains(&bare.len())
                && w.chars().all(|c| !c.is_ascii_lowercase())
            {
                out.push(w.to_string());
            }
        }
        i += 1;
    }
    out
}

fn links(text: &str, html: Option<&str>) -> Vec<String> {
    let mut raw: Vec<(String, String)> = Vec::new(); // (url, context line)
    for line in text.lines() {
        let mut rest = line;
        while let Some(i) = rest.find("http") {
            let tail = &rest[i..];
            if !(tail.starts_with("https://") || tail.starts_with("http://")) {
                rest = &rest[i + 4..];
                continue;
            }
            let end = tail
                .find(|c: char| c.is_whitespace() || "<>\"'".contains(c))
                .unwrap_or(tail.len());
            let url = tail[..end].trim_end_matches(['.', ',', ';', ':', ')', ']', '!', '?']);
            raw.push((url.to_string(), line.to_string()));
            rest = &tail[end..];
        }
    }
    if let Some(h) = html {
        let mut rest = h;
        while let Some(i) = rest.to_ascii_lowercase().find("href=") {
            let tail = &rest[i + 5..];
            let quote = tail.chars().next();
            let (url, consumed) = match quote {
                Some(q @ ('"' | '\'')) => {
                    let body = &tail[1..];
                    let end = body.find(q).unwrap_or(body.len());
                    (&body[..end], end + 1)
                }
                _ => {
                    let end = tail
                        .find(|c: char| c.is_whitespace() || c == '>')
                        .unwrap_or(tail.len());
                    (&tail[..end], end)
                }
            };
            // the link text right after the tag helps judge it ("Sign in")
            let after = &tail[consumed..];
            let label: String = after
                .split('<')
                .next()
                .map(|s| s.trim_start_matches(['>', ' ']).chars().take(80).collect())
                .unwrap_or_default();
            let url = url.replace("&amp;", "&");
            if url.starts_with("http") {
                raw.push((url, label));
            }
            rest = &tail[consumed.min(tail.len())..];
        }
    }
    let mut scored: Vec<(u8, String)> = Vec::new();
    for (url, ctx) in raw {
        let lu = url.to_lowercase();
        if LINK_EXCLUDE.iter().any(|x| lu.contains(x)) || scored.iter().any(|(_, u)| *u == url) {
            continue;
        }
        let in_url = LINK_WORDS.iter().any(|w| lu.contains(w));
        let in_ctx =
            has_code_word(&ctx) || LINK_WORDS.iter().any(|w| ctx.to_lowercase().contains(w));
        if in_url || in_ctx {
            scored.push((u8::from(in_url) * 2 + u8::from(in_ctx), url));
        }
    }
    scored.sort_by_key(|x| std::cmp::Reverse(x.0));
    scored.into_iter().take(5).map(|x| x.1).collect()
}

pub fn extract(subject: &str, text: &str, html: Option<&str>) -> Found {
    let mut scored: Vec<(i32, String)> = Vec::new();
    let mut add = |score: i32, c: String| {
        let bonus = if c.chars().filter(char::is_ascii_digit).count() == 6 {
            1
        } else {
            0
        };
        match scored.iter_mut().find(|(_, x)| *x == c) {
            Some(e) => e.0 = e.0.max(score + bonus),
            None => scored.push((score + bonus, c)),
        }
    };
    if has_code_word(subject) {
        for c in candidates(subject) {
            add(4, c);
        }
    }
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    for (i, line) in lines.iter().enumerate() {
        if !has_code_word(line) {
            continue;
        }
        for c in candidates(line) {
            add(3, c);
        }
        // "Your code is:" followed by the code on its own line(s)
        for (k, next) in lines
            .iter()
            .skip(i + 1)
            .filter(|l| !l.is_empty())
            .take(2)
            .enumerate()
        {
            for c in candidates(next) {
                add(2 - k as i32, c);
            }
        }
    }
    scored.sort_by_key(|x| std::cmp::Reverse(x.0));
    Found {
        codes: scored.into_iter().take(3).map(|x| x.1).collect(),
        links: links(text, html),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_codes() {
        let f = extract(
            "Your verification code",
            "Hi,\n\nYour verification code is 482913.\nIt expires in 10 minutes.",
            None,
        );
        assert_eq!(f.codes, vec!["482913"]);
        let f = extract(
            "Sign in to Example",
            "Use this code to sign in:\n\n  731 044\n\nOrder #20261234 shipped 2026-12-08",
            None,
        );
        assert_eq!(f.codes[0], "731044");
        let f = extract("G-482913 is your Google verification code", "", None);
        assert_eq!(f.codes, vec!["G-482913"]);
        let f = extract("Ihr Bestätigungscode", "Ihr Code lautet: K7QX2M", None);
        assert_eq!(f.codes, vec!["K7QX2M"]);
        let f = extract("Anmeldung", "Ihr Bestätigungscode: 5521", None);
        assert_eq!(f.codes, vec!["5521"]);
        let f = extract("", "Your PIN: 9182", None);
        assert_eq!(f.codes, vec!["9182"]);
    }

    #[test]
    fn no_false_positives() {
        let f = extract(
            "Your order 123456 has shipped",
            "Shipping to 8004 Zürich on 2026-12-08. Call +41 44 123 45 67.",
            None,
        );
        assert!(f.codes.is_empty(), "{:?}", f.codes);
        let f = extract("Newsletter", "In 2026 we grew by 1234 customers.", None);
        assert!(f.codes.is_empty(), "{:?}", f.codes);
        // the year next to "code" is still not a code
        let f = extract("Code of conduct 2026", "", None);
        assert!(f.codes.is_empty(), "{:?}", f.codes);
        for line in [
            "Use promo code SAVE20 at checkout",
            "Postal code: 8004",
            "Your order number 55123 and tracking code 77881",
            "Shipping 4412 items",
        ] {
            assert!(extract("", line, None).codes.is_empty(), "{line}");
        }
    }

    #[test]
    fn link_finding() {
        let text = "Click to sign in: https://app.example.com/auth/magic?token=abc123.\nUnsubscribe: https://x.com/unsubscribe?u=1\nVisit https://example.com/blog";
        let f = extract("Your sign-in link", text, None);
        assert_eq!(
            f.links,
            vec!["https://app.example.com/auth/magic?token=abc123"]
        );
        let html = r#"<p><a href="https://example.com/v?id=1&amp;t=2">Confirm your email</a> <a href='https://example.com/about'>About</a></p>"#;
        let f = extract("Welcome", "", Some(html));
        assert_eq!(f.links, vec!["https://example.com/v?id=1&t=2"]);
    }
}
