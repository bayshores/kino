//! The presses of a shoot that need the person's own yes: buttons that send, delete, pay or
//! publish, by what the page calls them.

use kino_platform::browser::{BrowserItem, BrowserPress};

use crate::shoot_actions::{origin_of, page_words, site_of};

/// Words on buttons that send, delete, pay or publish.
const RISKY_WORDS: [&str; 31] = [
    "send",
    "resend",
    "delete",
    "remove",
    "erase",
    "destroy",
    "trash",
    "wipe",
    "discard",
    "deactivate",
    "revoke",
    "terminate",
    "uninstall",
    "pay",
    "buy",
    "purchase",
    "checkout",
    "publish",
    "unpublish",
    "invite",
    "post",
    "tweet",
    "transfer",
    "unsubscribe",
    "subscribe",
    "donate",
    "withdraw",
    "refund",
    "reply",
    "submit",
    "deploy",
];
/// The same in more words. Up to two other words may stand between them ("Place your order").
const RISKY_PHRASES: [&[&str]; 14] = [
    &["check", "out"],
    &["place", "order"],
    &["order", "now"],
    &["confirm", "order"],
    &["complete", "order"],
    &["confirm", "payment"],
    &["cancel", "subscription"],
    &["cancel", "plan"],
    &["cancel", "order"],
    &["close", "account"],
    &["clear", "all"],
    &["clear", "data"],
    &["clear", "history"],
    &["go", "live"],
];
/// The most a question shows of an address before the app cuts its middle out.
const SHOWN_SITE: usize = 40;

/// Whether a button's name says that it sends, deletes, pays or publishes.
pub(crate) fn is_risky(name: &str) -> bool {
    let words = words_of(name);
    let near = |phrase: &[&str]| {
        words.iter().enumerate().any(|(at, word)| {
            let rest = &words[at + 1..words.len().min(at + 4)];
            word == phrase[0] && rest.iter().any(|word| word == phrase[1])
        })
    };
    words
        .iter()
        .any(|word| RISKY_WORDS.contains(&word.as_str()))
        || RISKY_PHRASES.iter().any(|phrase| near(phrase))
}

/// The words of a name in lower case: `deleteAccount2` is delete, account and 2.
fn words_of(name: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut before = ' ';
    for c in name.chars() {
        let new_word = !c.is_alphanumeric()
            || (before.is_lowercase() && c.is_uppercase())
            || (before.is_alphabetic() != c.is_alphabetic());
        if new_word {
            words.push(String::new());
        }
        if c.is_alphanumeric()
            && let Some(word) = words.last_mut()
        {
            word.extend(c.to_lowercase());
        }
        before = c;
    }
    words.retain(|word| !word.is_empty());
    words
}

/// What the person would allow when a press on this thing is risky: the name a page gives it, or
/// the words seen on it when only those tell.
pub(crate) fn risky_item(item: &BrowserItem, flagged: bool) -> Option<String> {
    let words = item.words.as_deref().unwrap_or_default();
    let name = if !is_risky(&item.name) && is_risky(words) || item.name.is_empty() {
        words
    } else {
        &item.name
    };
    (flagged || is_risky(name)).then(|| match page_words(name, 80) {
        empty if empty.is_empty() => format!("the {} without a name", item.kind),
        name => name,
    })
}

/// The same for a key, by what it would press.
pub(crate) fn risky_key(key: &str, presses: &[BrowserPress], flagged: bool) -> Option<String> {
    let named = |press: &BrowserPress| {
        let words = press.words.as_deref().unwrap_or_default();
        let name = [press.name.as_str(), words];
        let name = name.into_iter().find(|name| is_risky(name))?;
        let name = page_words(name, 80);
        Some(if press.near {
            format!("{key} beside {name}")
        } else {
            name
        })
    };
    let risky = presses.iter().find_map(named);
    risky.or_else(|| flagged.then(|| format!("the {key} key")))
}

/// A press the person has to allow. Their yes is for this button on this page of this shoot.
#[derive(Clone)]
pub(crate) struct Press {
    pub name: String,
    pub url: String,
    pub shoot: String,
}

impl Press {
    pub(crate) fn target(&self) -> String {
        let (shoot, url, name) = (&self.shoot, &self.url, self.name.to_lowercase());
        format!("press:{shoot}:{url}:{name}")
    }

    /// Where it is, for the question: `localhost:3000/projects/7`, or only the site when the rest
    /// would push the site's own name out of the question.
    pub(crate) fn place(&self) -> String {
        let origin = origin_of(&self.url).unwrap_or_default();
        let site = site_of(&origin);
        let path = self.url.strip_prefix(&origin).unwrap_or_default();
        let path = path.split(['?', '#']).next().unwrap_or_default();
        let whole = format!("{site}{}", path.trim_end_matches('/'));
        if whole.chars().count() > SHOWN_SITE {
            return site.to_string();
        }
        whole
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_risky_name_is_told_by_whole_words() {
        for name in [
            "Send",
            "Delete account",
            "Place order",
            "Place your order",
            "PAY $12",
            "Pay12",
            "Check-out",
            "deleteAccount",
            "Empty trash",
            "Clear all data",
            "Cancel my subscription",
        ] {
            assert!(is_risky(name), "{name}");
        }
        for name in [
            "Sender name",
            "Export",
            "Posture",
            "Order by date",
            "New project",
            "Cancel",
            "Clear",
            "Payment methods",
        ] {
            assert!(!is_risky(name), "{name}");
        }
    }

    #[test]
    fn a_press_goes_by_what_is_seen_and_what_the_key_would_press() {
        let item = |name: &str, words: Option<&str>| BrowserItem {
            n: 1,
            kind: "button".into(),
            name: name.into(),
            words: words.map(str::to_string),
            area: [0.0; 4],
        };
        let risky = |name: &str, words| risky_item(&item(name, words), false);
        assert_eq!(risky("Continue", Some("Delete all")).unwrap(), "Delete all");
        assert_eq!(risky("Send it", Some("Go")).unwrap(), "Send it");
        assert_eq!(risky("Continue", None), None);
        let blank = risky_item(&item("", None), true);
        assert_eq!(blank.unwrap(), "the button without a name");

        let press = |name: &str, near| BrowserPress {
            name: name.into(),
            words: None,
            near,
        };
        let key = |presses: &[BrowserPress], flagged| risky_key("enter", presses, flagged);
        assert_eq!(key(&[press("Send", false)], false).unwrap(), "Send");
        let near = [press("Attach", true), press("Send", true)];
        assert_eq!(key(&near, false).unwrap(), "enter beside Send");
        assert_eq!(key(&[press("Search", false)], false), None);
        assert_eq!(key(&[], true).unwrap(), "the enter key");
    }

    #[test]
    fn a_question_names_the_page_but_never_cuts_the_site() {
        let place = |url: &str| {
            let press = Press {
                name: "Send".into(),
                url: url.into(),
                shoot: "s".into(),
            };
            press.place()
        };
        assert_eq!(place("http://localhost:3000/"), "localhost:3000");
        assert_eq!(place("http://localhost:3000/a/7?b=1"), "localhost:3000/a/7");
        let long = format!("https://shop.example.com/{}", "x".repeat(60));
        assert_eq!(place(&long), "shop.example.com");
    }
}
