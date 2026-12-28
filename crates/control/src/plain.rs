//! What another device says, made safe to print.
use serde_json::Value;

/// Takes out of what a device says whatever would steer a terminal it is
/// shown in: every control character but the end of a line and a tab.
pub fn plain(value: &mut Value) {
    match value {
        Value::String(text) => plain_text(text),
        Value::Array(items) => items.iter_mut().for_each(plain),
        Value::Object(map) => {
            if map.keys().any(|key| key.contains(steers)) {
                let entries = std::mem::take(map).into_iter();
                *map = entries
                    .map(|(mut key, value)| {
                        plain_text(&mut key);
                        (key, value)
                    })
                    .collect();
            }
            map.values_mut().for_each(plain);
        }
        _ => {}
    }
}

/// [`plain`] for one text.
pub fn plain_text(text: &mut String) {
    if text.contains(steers) {
        text.retain(|c| !steers(c));
    }
}

fn steers(c: char) -> bool {
    c.is_control() && !matches!(c, '\n' | '\t')
}
