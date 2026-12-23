//! Short readable names for found videos and films. A title as uploaded can be long and full of
//! symbols ("𝕿𝖎𝖉𝖊 🍀 | EDIT 【4K】"): it is kept as data, and the lines an agent or a person
//! reads show this name with the maker.

use unicode_normalization::UnicodeNormalization;

/// The longest name and maker shown.
const NAME_CHARS: usize = 44;
const MAKER_CHARS: usize = 28;
/// Parts of a title that say how the file was made, not what it is.
const FILE_WORDS: [&str; 14] = [
    "4k",
    "8k",
    "hd",
    "uhd",
    "hdr",
    "1080p",
    "2160p",
    "60fps",
    "4k 60fps",
    "official video",
    "official",
    "video",
    "shorts",
    "edited",
];

/// Lowercase words only, to tell whether two titles name the same film: what follows a dash,
/// a bracket or "open movie" is left out.
pub(crate) fn plain_key(title: &str) -> String {
    let lower: String = title.nfkc().collect::<String>().to_lowercase();
    let head = [" - ", " | ", " (", " [", ": "]
        .iter()
        .filter_map(|mark| lower.find(mark))
        .filter(|at| *at > 0)
        .min()
        .map_or(lower.as_str(), |at| &lower[..at]);
    let head = head.replace("open movie", "").replace("short film", "");
    let key: String = head.chars().filter(|c| c.is_alphanumeric()).collect();
    if key.is_empty() {
        return lower.chars().filter(|c| c.is_alphanumeric()).collect();
    }
    key
}

/// Letters spaced out for looks ("N O S T A L G I C") put back into one word.
fn joined_letters(words: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut at = 0;
    while at < words.len() {
        let run = words[at..]
            .iter()
            .take_while(|w| w.chars().count() == 1 && w.chars().all(char::is_alphabetic))
            .count();
        if run >= 4 {
            out.push(words[at..at + run].concat());
            at += run;
        } else {
            out.push(words[at].to_string());
            at += 1;
        }
    }
    out
}

/// One part of a title without symbols, hashtags and decorated letters.
fn plain_part(part: &str) -> String {
    let kept: String = part
        .chars()
        .map(|c| match c {
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{2013}' | '\u{2014}' => '-',
            c if c.is_alphanumeric() => c,
            '\'' | '&' | '-' | ',' | '.' | '!' | '?' | '/' | '+' | '$' | '%' | '@' | '#' => c,
            _ => ' ',
        })
        .collect();
    let words: Vec<&str> = kept
        .split_whitespace()
        .filter(|w| !w.starts_with('#') || w[1..].bytes().all(|b| b.is_ascii_digit()))
        .filter(|w| w.chars().any(char::is_alphanumeric) || matches!(*w, "-" | "&" | "+"))
        .collect();
    let text = joined_letters(&words).join(" ");
    text.trim_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '!' | '?' | '$' | '%'))
        .to_string()
}

fn cut(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_string();
    }
    let head: String = text.chars().take(most + 1).collect();
    let end = head
        .rfind(' ')
        .filter(|at| *at > most / 2)
        .unwrap_or_else(|| head.char_indices().nth(most).map_or(head.len(), |(i, _)| i));
    head[..end]
        .trim_end_matches(|c: char| !c.is_alphanumeric())
        .to_string()
}

/// The title's readable name, at most 44 characters: its first parts in plain letters.
pub(crate) fn short_name(title: &str, maker: &str) -> String {
    let title: String = title.nfkc().collect();
    let maker = plain_part(&maker.nfkc().collect::<String>()).to_lowercase();
    let mut name = String::new();
    for part in title.split(['|', '[', ']', '(', ')', '{', '}', '【', '】', '•', '~', '"']) {
        let part = plain_part(part);
        let lower = part.to_lowercase();
        if part.is_empty() || lower == maker || FILE_WORDS.contains(&lower.as_str()) {
            continue;
        }
        let long = name.chars().count() + 2 + part.chars().count() > NAME_CHARS;
        if long && name.chars().count() > 12 {
            break;
        }
        if !name.is_empty() {
            name.push_str(", ");
        }
        name.push_str(&part);
    }
    if name.is_empty() {
        return "untitled".to_string();
    }
    cut(&name, NAME_CHARS)
}

/// The maker's name as shown, empty when it is not known.
pub(crate) fn short_maker(maker: &str) -> String {
    let maker = plain_part(&maker.nfkc().collect::<String>());
    if maker.eq_ignore_ascii_case("unknown") {
        return String::new();
    }
    cut(&maker, MAKER_CHARS)
}

/// `"<name>" by <maker>`.
pub(crate) fn name_by(title: &str, maker: &str) -> String {
    let (name, maker) = (short_name(title, maker), short_maker(maker));
    match maker.is_empty() {
        true => format!("\"{name}\""),
        false => format!("\"{name}\" by {maker}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_full_of_symbols_gets_a_short_name_with_its_maker() {
        for (title, maker, shown) in [
            (
                "8 CUTTERS. 1 HARBOR. 🌟 | Night Rowing Club Special 👾. ",
                "𝕿𝖎𝖉𝖊 🍀 and 5 more",
                "\"8 CUTTERS. 1 HARBOR\" by Tide and 5 more",
            ),
            (
                ".HARBOR FILM [TK6] [2ND]",
                "quiet heron",
                "\"HARBOR FILM, TK6, 2ND\" by quiet heron",
            ),
            (
                "N O S T A L G I C   90's Ferry Film #ferry #sea",
                "T.K.O Media",
                "\"NOSTALGIC 90's Ferry Film\" by T.K.O Media",
            ),
            (
                "Paper Lanterns \u{2014} Row Home x Lowtide | Multi Camera [Ferry Contest Winner]",
                "Saltwaterpicturehouse",
                "\"Paper Lanterns - Row Home x Lowtide\" by Saltwaterpicturehouse",
            ),
            ("【4K】🔥🔥", "Unknown", "\"untitled\""),
            (
                "【TKPP】TKO - LIGHTHOUSE, a very long line about a concert",
                "TV",
                "\"TKPP, TKO - LIGHTHOUSE, a very long line\" by TV",
            ),
        ] {
            assert_eq!(name_by(title, maker), shown);
        }
        let long = short_name(&"many words in one title ".repeat(9), "");
        assert!(long.chars().count() <= NAME_CHARS && long.ends_with(char::is_alphanumeric));
        // The same film under two titles.
        assert_eq!(plain_key("Fox - Open Movie"), plain_key("FOX (2020)"));
        assert_ne!(plain_key("Fox"), plain_key("Foxes at night"));
    }
}
