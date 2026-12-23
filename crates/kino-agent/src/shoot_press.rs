//! The presses of a shoot that need the person's own yes: buttons that send, delete, pay or
//! publish, by what the page calls them.

use kino_platform::browser::{BrowserItem, BrowserPress};

use crate::shoot_actions::{origin_of, page_words, site_of};

/// Words on buttons that send, delete, pay or publish, or that lose work or end a session.
const RISKY_WORDS: [&str; 38] = [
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
    "bin",
    "replace",
    "overwrite",
    "reset",
    "quit",
    "logout",
    "signout",
];
/// The same in German, French, Spanish, Italian, Portuguese and Dutch: an app follows the
/// language of the Mac.
const RISKY_ABROAD: [&str; 52] = [
    "l\u{f6}schen",
    "entfernen",
    "papierkorb",
    "senden",
    "absenden",
    "kaufen",
    "bezahlen",
    "bestellen",
    "ver\u{f6}ffentlichen",
    "ersetzen",
    "\u{fc}berschreiben",
    "zur\u{fc}cksetzen",
    "verwerfen",
    "abmelden",
    "beenden",
    "supprimer",
    "effacer",
    "corbeille",
    "envoyer",
    "payer",
    "acheter",
    "commander",
    "publier",
    "remplacer",
    "r\u{e9}initialiser",
    "quitter",
    "d\u{e9}connecter",
    "eliminar",
    "borrar",
    "papelera",
    "enviar",
    "pagar",
    "comprar",
    "publicar",
    "reemplazar",
    "restablecer",
    "elimina",
    "cestino",
    "invia",
    "paga",
    "acquista",
    "pubblica",
    "sostituisci",
    "excluir",
    "apagar",
    "substituir",
    "verwijder",
    "prullenmand",
    "verstuur",
    "betaal",
    "koop",
    "vervang",
];
/// The same in languages that write no spaces: delete, send, buy, pay, publish, replace.
const RISKY_SIGNS: [&str; 14] = [
    "\u{524a}\u{9664}",
    "\u{9001}\u{4fe1}",
    "\u{8cfc}\u{5165}",
    "\u{516c}\u{958b}",
    "\u{7f6e}\u{304d}\u{63db}\u{3048}",
    "\u{5220}\u{9664}",
    "\u{53d1}\u{9001}",
    "\u{8d2d}\u{4e70}",
    "\u{652f}\u{4ed8}",
    "\u{53d1}\u{5e03}",
    "\u{66ff}\u{6362}",
    "\u{c0ad}\u{c81c}",
    "\u{bcf4}\u{b0b4}\u{ae30}",
    "\u{ad6c}\u{b9e4}",
];
/// The same in more words. Up to two other words may stand between them ("Place your order").
const RISKY_PHRASES: [&[&str]; 20] = [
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
    &["don", "save"],
    &["log", "out"],
    &["sign", "out"],
    &["nicht", "sichern"],
    &["pas", "enregistrer"],
    &["no", "guardar"],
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
    let risky = |word: &str| RISKY_WORDS.contains(&word) || RISKY_ABROAD.contains(&word);
    words.iter().any(|word| risky(word))
        || RISKY_SIGNS.iter().any(|sign| name.contains(sign))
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
        let name = name.into_iter().find(|name| is_risky(name));
        let name = name.or(press.asks.then_some(&press.name))?;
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

/// The same for a choice from a menu.
pub(crate) fn risky_choice(menu: &str, value: &str, flagged: bool) -> Option<String> {
    let name = format!("{value} in {menu}");
    (flagged || is_risky(&name)).then(|| page_words(&name, 80))
}

/// A press the person has to allow. Their yes is for this button on this page of this shoot.
#[derive(Clone)]
pub(crate) struct Press {
    pub name: String,
    pub url: String,
    /// The name of the Mac app it is in.
    pub app: Option<String>,
    /// The title of that app's window: which project, mail or document it is about.
    pub window: String,
    pub shoot: String,
}

impl Press {
    pub(crate) fn target(&self) -> String {
        let (shoot, url, name) = (&self.shoot, &self.url, self.name.to_lowercase());
        match self.window.as_str() {
            "" => format!("press:{shoot}:{url}:{name}"),
            window => format!("press:{shoot}:{url}:{window}:{name}"),
        }
    }

    /// Where it is, for the question: `localhost:3000/projects/7`, or only the site when the rest
    /// would push the site's own name out of the question. For an app its name.
    pub(crate) fn place(&self) -> String {
        if let Some(name) = &self.app {
            return name.clone();
        }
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
            "Move to Bin",
            "Replace",
            "Overwrite",
            "Reset",
            "Quit Harbor",
            "Don\u{2019}t Save",
            "Log Out Sam",
            "Sign out",
            "L\u{f6}schen",
            "Nicht sichern",
            "Envoyer",
            "\u{524a}\u{9664}\u{3059}\u{308b}",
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
            "Binary",
            "Save",
            "Sign in",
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
            asks: name == "enter in Message",
        };
        let key = |presses: &[BrowserPress], flagged| risky_key("enter", presses, flagged);
        assert_eq!(key(&[press("Send", false)], false).unwrap(), "Send");
        let near = [press("Attach", true), press("Send", true)];
        assert_eq!(key(&near, false).unwrap(), "enter beside Send");
        assert_eq!(key(&[press("Search", false)], false), None);
        let unknown = [press("Emoji", true), press("enter in Message", false)];
        assert_eq!(key(&unknown, false).unwrap(), "enter in Message");
        assert_eq!(key(&[], true).unwrap(), "the enter key");

        let trash = risky_choice("Actions", "Move to Trash", false);
        assert_eq!(trash.unwrap(), "Move to Trash in Actions");
        assert_eq!(risky_choice("Size", "Large", false), None);
    }

    #[test]
    fn a_question_names_the_page_but_never_cuts_the_site() {
        let place = |url: &str| {
            let press = Press {
                name: "Send".into(),
                url: url.into(),
                app: None,
                window: String::new(),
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
