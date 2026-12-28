//! The words that say a step pays, sends, deletes or otherwise commits: in the name of what is pressed, the option
//! that is picked and the address that is opened. It is a list, so it can miss a word; a false hit only asks.

use periscope_driver::Node;

/// Verbs a button commits with, also said as "-ing" ("Deleting…"). No "-s" and no "-ed": those name pages and
/// states ("Books", "Deleted items").
const VERBS: &[&str] = &[
    "pay",
    "buy",
    "purchase",
    "order",
    "checkout",
    "send",
    "delete",
    "remove",
    "transfer",
    "subscribe",
    "unsubscribe",
    "donate",
    "withdraw",
    "confirm",
    "submit",
    "deactivate",
    "publish",
    "book",
    "authorize",
    "authorise",
    "approve",
    "sell",
    "erase",
    "destroy",
    "wipe",
    "terminate",
    "revoke",
    "reserve",
    "merge",
    "disable",
    "discard",
    "reset",
    "bid",
];

/// A name the page wrote, lowercased, as it stands and with `camelCase` split; soft hyphens and zero-width
/// characters are dropped, so that they cannot hide a word.
pub(crate) fn readings(name: &str) -> [String; 2] {
    let seen: String = name
        .chars()
        .filter(|c| {
            !matches!(
                c,
                '\u{ad}' | '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}'
            )
        })
        .collect();
    let mut split = String::new();
    let mut lower = false;
    for c in seen.chars() {
        if lower && c.is_uppercase() {
            split.push(' ');
        }
        lower = c.is_lowercase();
        split.push(c);
    }
    [seen.to_lowercase(), split.to_lowercase()]
}

fn form_of(word: &str, verb: &str) -> bool {
    word == verb
        || word.strip_suffix("ing").is_some_and(|stem| {
            stem == verb
                // deleting
                || verb.strip_suffix('e') == Some(stem)
                // submitting
                || (stem.starts_with(verb) && stem[verb.len()..].chars().eq(verb.chars().last()))
        })
}

/// Whether the words say that something is paid, sent, deleted or otherwise committed. English, Ukrainian and
/// Russian; it can miss words that say none of these.
fn commits(text: &str) -> bool {
    const WORDS: &[&str] = &[
        "payment",
        "payments",
        "paynow",
        "deletion",
        "removal",
        "оплатити",
        "оплата",
        "сплатити",
        "купити",
        "придбати",
        "замовити",
        "надіслати",
        "відправити",
        "видалити",
        "переказати",
        "підтвердити",
        "підтверджую",
        "відписатися",
        "деактивувати",
        "опублікувати",
        "забронювати",
        "продати",
        "стерти",
        "подати",
        "оплатить",
        "купить",
        "удалить",
        "заказать",
        "отправить",
        "подтвердить",
        "перевести",
        "отписаться",
        "деактивировать",
        "опубликовать",
        "забронировать",
        "продать",
        "зарезервувати",
        "зарезервировать",
        "вимкнути",
        "отключить",
        "скинути",
        "сбросить",
        "злити",
        "слить",
        "видалення",
        "удаление",
    ];
    // Words that stop something only next to what they stop: alone they close a dialog.
    const PAIRS: [(&[&str], &[&str]); 4] = [
        (
            &["close", "cancel"],
            &[
                "account",
                "subscription",
                "order",
                "booking",
                "plan",
                "membership",
            ],
        ),
        (
            &["скасувати", "отменить"],
            &["підписку", "замовлення", "бронювання", "подписку", "заказ"],
        ),
        (
            &["empty", "emptying"],
            &["trash", "bin", "cart", "basket", "folder", "spam"],
        ),
        (&["очистити", "очистить"], &["кошик", "корзину"]),
    ];
    readings(text).iter().any(|text| {
        let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric()).collect();
        words
            .iter()
            .any(|w| WORDS.contains(w) || VERBS.iter().any(|v| form_of(w, v)))
            || PAIRS.iter().any(|(stops, things)| {
                words.iter().any(|w| stops.contains(w)) && words.iter().any(|w| things.contains(w))
            })
    })
}

/// "Post" publishes; "Posts", "Blog post" and "Read the post" go to a page.
fn publishes(name: &str) -> bool {
    readings(name).iter().any(|text| {
        let words: Vec<&str> = text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        matches!(words.first(), Some(&("post" | "repost")))
            || words == ["posting"]
            || words.windows(2).any(|w| w == ["and", "post"])
    })
}

/// A button, link or form that commits to something, by the words of its name.
pub fn consequential(name: &str) -> bool {
    commits(name) || publishes(name)
}

/// An address that itself commits: `/account/delete?confirm=1`. Its path, query and fragment are read as words.
pub(super) fn commits_address(url: &str) -> bool {
    let Ok(u) = url::Url::parse(url) else {
        return false;
    };
    let said: Vec<String> = [Some(u.path()), u.query(), u.fragment()]
        .into_iter()
        .flatten()
        .flat_map(|part| url::form_urlencoded::parse(part.as_bytes()))
        .map(|(k, v)| format!("{k} {v}"))
        .collect();
    commits(&said.join(" "))
}

/// The option a select would pick says that it commits: by the value given or by the label it shows.
fn commits_option(nodes: &[Node], choice: &Node, value: &str) -> bool {
    let options = nodes
        .iter()
        .position(|n| n.reference.is_some() && n.reference == choice.reference)
        .into_iter()
        .flat_map(|at| {
            let depth = nodes[at].depth;
            nodes[at + 1..].iter().take_while(move |n| n.depth > depth)
        });
    consequential(value)
        || options
            .filter(|n| n.tag == "option" && (n.value.as_deref() == Some(value) || n.name == value))
            .any(|n| consequential(&n.name) || n.value.as_deref().is_some_and(consequential))
}

/// A button with no name could do any of those.
pub(crate) fn risky(role: &str, name: &str) -> bool {
    consequential(name) || (role == "button" && name.trim().is_empty())
}

/// Whether pressing a button or link says so: its name, the words inside it and, for a link, the address it leads to.
fn commits_press(url: &str, role: &str, name: &str, says: &[String], href: Option<&str>) -> bool {
    risky(role, name)
        || says.iter().any(|words| consequential(words))
        || href.is_some_and(|href| {
            url::Url::parse(url)
                .and_then(|base| base.join(href))
                .is_ok_and(|to| commits_address(to.as_str()))
        })
}

/// Whether the step on `node` says so itself. No value is a press (a click, or Enter): the element, and every button
/// or link a press on it uses as well. A value commits only as the option of a select; typing commits nothing.
pub(super) fn commits_step(url: &str, nodes: &[Node], node: &Node, value: Option<&str>) -> bool {
    match value {
        None => {
            commits_press(url, &node.role, &node.name, &node.says, node.href.as_deref())
                || node
                    .within
                    .iter()
                    .any(|c| commits_press(url, &c.role, &c.name, &c.says, c.href.as_deref()))
        }
        Some(value) => node.tag == "select" && commits_option(nodes, node, value),
    }
}
