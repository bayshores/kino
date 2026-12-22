//! Names for a program's code, so kino can tell when two edits run the same one.

/// A short id of the code itself: comments and spacing do not count.
pub fn code_id(code: &str) -> String {
    hash(&words(code), false)
}

/// The same, with every number left out too: one program with other constants keeps this id.
pub fn shape_id(code: &str) -> String {
    hash(&words(code), true)
}

/// The words, numbers and signs of `code`, in order. `//!` lines count, other comments do not.
fn words(code: &str) -> Vec<String> {
    let mut found = Vec::new();
    let chars: Vec<char> = code.chars().collect();
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        let next = chars.get(at + 1).copied();
        if c == '/' && next == Some('/') && chars.get(at + 2) != Some(&'!') {
            while at < chars.len() && chars[at] != '\n' {
                at += 1;
            }
        } else if c == '/' && next == Some('*') {
            at += 2;
            while at < chars.len() && !(chars[at] == '*' && chars.get(at + 1) == Some(&'/')) {
                at += 1;
            }
            at += 2;
        } else if c.is_alphanumeric() || c == '_' {
            let number = c.is_ascii_digit();
            let start = at;
            while at < chars.len()
                && (chars[at].is_alphanumeric()
                    || chars[at] == '_'
                    || (number && chars[at] == '.' && chars.get(at + 1) != Some(&'.')))
            {
                at += 1;
            }
            found.push(chars[start..at].iter().collect());
        } else {
            if !c.is_whitespace() {
                found.push(c.to_string());
            }
            at += 1;
        }
    }
    found
}

/// FNV-1a: the same on every machine and in every version, since the ids are kept on disk.
fn hash(words: &[String], any_number: bool) -> String {
    let mut sum = 0xcbf2_9ce4_8422_2325_u64;
    for word in words {
        let word = if any_number && word.starts_with(|c: char| c.is_ascii_digit()) {
            "0"
        } else {
            word
        };
        for byte in word.bytes().chain([0]) {
            sum = (sum ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{sum:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_ignore_comments_and_spacing_and_the_shape_ignores_numbers_too() {
        let a = "//! param heat 0..4 = 2\nfn paint(uv: vec2f) -> vec4f { return layer(uv) * 0.5; }";
        let spaced = "//! param heat 0..4 = 2\n// warm\nfn paint(uv:vec2f)->vec4f {\n  return layer(uv)*0.5; /* half */\n}";
        let other_number = a.replace("0.5", "0.75").replace("= 2", "= 3");
        let other_code = a.replace("layer(uv)", "behind(uv)");
        assert_eq!(code_id(a), code_id(spaced));
        assert_ne!(code_id(a), code_id(&other_number));
        assert_eq!(shape_id(a), shape_id(&other_number));
        assert_ne!(shape_id(a), shape_id(&other_code));
        // Kept on disk: a changed hash would forget every program people have used.
        assert_eq!(code_id("fn"), "dcb5f018fedcdc4f".to_string());
    }
}
