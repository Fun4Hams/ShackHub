// SPDX-License-Identifier: GPL-3.0-or-later
//! Sending text in CW. The radio or its software makes the code: it gets
//! the text, so the timing does not depend on the network in between.
//!
//! `radio.x.cw.send` takes the text. `radio.x.tx.cw` is on while it is sent,
//! which counts as transmitting like PTT does; setting it to off stops.

use crate::cw;
use crate::state::Value;

/// Longest text a radio is given at once.
pub const LONGEST: usize = 200;
/// The same for a Yaesu, which keeps it in a memory.
pub const LONGEST_YAESU: usize = 50;

/// `radio.x` for a key that takes text to send.
pub fn sender(key: &str) -> Option<&str> {
    key.strip_suffix(".cw.send")
        .filter(|r| r.starts_with("radio."))
}

/// The same for text in RTTY.
pub fn rtty_sender(key: &str) -> Option<&str> {
    key.strip_suffix(".rtty.send")
        .filter(|r| r.starts_with("radio."))
}

/// The same for text in the mode the radio is in: `radio.x.text.send`.
pub fn text_sender(key: &str) -> Option<&str> {
    key.strip_suffix(".text.send")
        .filter(|r| r.starts_with("radio."))
}

/// The same for the name of a recording: `radio.x.sound.play`.
pub fn sound_player(key: &str) -> Option<&str> {
    key.strip_suffix(".sound.play")
        .filter(|r| r.starts_with("radio."))
}

/// Whether a key takes text to send, or the name of a recording.
pub fn takes_text(key: &str) -> bool {
    let all = [sender, rtty_sender, text_sender, sound_player];
    all.iter().any(|f| f(key).is_some())
}

/// Whether setting this key would make a radio transmit.
pub fn would_transmit(key: &str, value: &Value) -> bool {
    takes_text(key) || (crate::engine::is_tx_key(key) && value.as_bool())
}

/// The text with only what can be sent: capital letters, single spaces.
pub fn clean(text: &str) -> String {
    let known: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| *c == ' ' || cw::morse(*c).is_some())
        .collect();
    let words: Vec<&str> = known.split(' ').filter(|w| !w.is_empty()).collect();
    words.join(" ").to_ascii_uppercase()
}

/// How long sending takes, in ms.
pub fn duration_ms(text: &str, wpm: f64) -> f64 {
    let mut dits = 0.0;
    for c in text.chars() {
        dits += match cw::morse(c) {
            // Each part with the gap after it, and the rest of the gap
            // between characters.
            Some(m) => {
                2.0 + m
                    .chars()
                    .map(|p| if p == '-' { 4.0 } else { 2.0 })
                    .sum::<f64>()
            }
            None => 4.0,
        };
    }
    dits * 1200.0 / wpm.clamp(4.0, 80.0)
}

/// The text as TCI wants it: some characters have a meaning there.
pub fn for_tci(text: &str) -> String {
    clean(text).replace(',', "~")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_can_be_sent() {
        assert_eq!(clean(" cq  cq de dl1abc/p\nk "), "CQ CQ DE DL1ABC/P K");
        assert_eq!(clean("a;b:c|d<e>{f}"), "ABCDEF");
        assert_eq!(clean("ö;"), "");
        assert_eq!(for_tci("tu, 73;trx:0"), "TU~ 73TRX0");
    }

    #[test]
    fn paris_takes_a_minute_at_its_speed() {
        for wpm in [12.0, 25.0] {
            let all = duration_ms("PARIS ", wpm) * wpm;
            assert!((all - 60_000.0).abs() < 1.0, "{all}");
        }
    }

    #[test]
    fn what_transmits() {
        let text = |s: &str| Value::Text(s.into());
        assert!(would_transmit("radio.sdr.cw.send", &text("CQ")));
        assert!(would_transmit("radio.sdr.rtty.send", &text("CQ")));
        assert!(!would_transmit("radio.sdr.rtty.halt", &Value::Bool(true)));
        assert!(would_transmit("radio.sdr.tx.cw", &Value::Bool(true)));
        assert!(!would_transmit("radio.sdr.tx.cw", &Value::Bool(false)));
        assert!(!would_transmit("radio.sdr.cw.speed", &Value::Number(20.0)));
    }
}
