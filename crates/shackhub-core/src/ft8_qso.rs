// SPDX-License-Identifier: GPL-3.0-or-later
//! One QSO in FT8 or FT4: what to send next, from what was heard. The
//! operator starts each one; it ends after the 73, or when nobody answers.
//!
//! | who called CQ sends | who answers sends   |
//! |---------------------|---------------------|
//! | `CQ DL1ABC JN58`    | `DL1ABC K1XYZ FN42` |
//! | `K1XYZ DL1ABC -07`  | `DL1ABC K1XYZ R-12` |
//! | `K1XYZ DL1ABC RR73` | `DL1ABC K1XYZ 73`   |
//!
//! In a contest with the locator as the exchange there are no reports:
//!
//! | who called CQ sends     | who answers sends    |
//! |-------------------------|----------------------|
//! | `CQ TEST DL1ABC JN58`   | `DL1ABC K1XYZ FN42`  |
//! | `K1XYZ DL1ABC R JN58`   | `DL1ABC K1XYZ RR73`  |

use crate::config::Station;
use crate::ft8::{is_grid, plausible, Heard};
use serde::{Deserialize, Serialize};

/// So often a CQ goes out without an answer.
pub const CQ_CALLS: u32 = 10;
/// So often any other message is sent without an answer, unless the operator
/// chooses something else.
pub const CALLS: u32 = 6;
/// So many periods in a row without a sign of a station called
/// automatically: it is gone, and there are others.
const SILENT: u32 = 3;
/// So often a QSO is taken up again after it was given up.
const AGAIN: u32 = 3;

/// Contests with the locator as the exchange: ADIF's name, and what is
/// called after CQ. WSJT-X uses the same words.
pub const CONTESTS: [(&str, &str); 2] = [("ARRL-DIGI", "TEST"), ("WW-DIGI", "WW")];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    Cq,
    Grid,
    Report,
    RogerReport,
    RogerBye,
    Bye,
}

/// What the last word of a message to us means.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Said {
    Call,
    Report(i32),
    Roger(i32),
    RogerGrid,
    RogerBye,
    Bye,
    Other,
}

fn said(text: &str) -> Said {
    let mut words = text.split_whitespace().skip(2);
    let Some(w) = words.next() else {
        return Said::Call;
    };
    if let Some(g) = words.next() {
        let contest = w == "R" && is_grid(g) && words.next().is_none();
        return if contest {
            Said::RogerGrid
        } else {
            Said::Other
        };
    }
    let number = |s: &str| {
        let signed = s.starts_with(['+', '-']) && s.len() == 3;
        s.parse::<i32>().ok().filter(|_| signed)
    };
    match w {
        "RR73" | "RRR" => Said::RogerBye,
        "73" => Said::Bye,
        w if is_grid(w) => Said::Call,
        w => match (number(w), w.strip_prefix('R').and_then(number)) {
            (Some(n), _) => Said::Report(n),
            (_, Some(n)) => Said::Roger(n),
            _ => Said::Other,
        },
    }
}

/// The report for a signal, as both programs write it.
fn report(snr: i32) -> i32 {
    snr.clamp(-30, 30)
}

/// A contact that both sides confirmed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Contact {
    pub call: String,
    pub grid: String,
    pub sent: i32,
    pub rcvd: i32,
    /// Locators were exchanged instead of reports: nothing is in `rcvd`.
    #[serde(default)]
    pub locators: bool,
    /// Unix time in ms.
    pub began: i64,
    pub ended: i64,
}

pub struct Qso {
    me: Station,
    /// What is called after CQ in a contest; empty without one.
    contest: &'static str,
    his: String,
    grid: String,
    sent: Option<i32>,
    rcvd: Option<i32>,
    step: Step,
    /// How often this step was sent.
    tries: u32,
    /// So often each message is sent.
    most: u32,
    /// Whether the other station has answered us.
    answered: bool,
    /// Periods in a row in which it was not heard at all.
    silent: u32,
    /// Nobody chose this station: do not wait long for it.
    automatic: bool,
    /// How often it was taken up again.
    again: u32,
    began: Option<i64>,
    contact: Option<Contact>,
    /// Why there is nothing more to send. Empty after a complete QSO.
    over: Option<String>,
}

impl Qso {
    fn new(me: &Station, step: Step) -> Self {
        Qso {
            me: me.clone(),
            contest: "",
            his: String::new(),
            grid: String::new(),
            sent: None,
            rcvd: None,
            step,
            tries: 0,
            most: CALLS,
            answered: false,
            silent: 0,
            automatic: false,
            again: 0,
            began: None,
            contact: None,
            over: None,
        }
    }

    pub fn cq(me: &Station) -> Self {
        Self::new(me, Step::Cq)
    }

    /// `CQ TEST` and the like, with the locator as the exchange.
    pub fn cq_contest(me: &Station, contest: &'static str) -> Self {
        let mut q = Self::cq(me);
        q.contest = contest;
        q
    }

    /// Call the station that sent `text`, or answer it if it called us.
    pub fn answer(me: &Station, text: &str, snr: i32, at: i64) -> Result<Self, String> {
        Self::answer_contest(me, "", text, snr, at)
    }

    /// The same in a contest.
    pub fn answer_contest(
        me: &Station,
        contest: &'static str,
        text: &str,
        snr: i32,
        at: i64,
    ) -> Result<Self, String> {
        let h = Heard::parse(text);
        let his = h.call.ok_or("This message does not say who sent it")?;
        if same(&his, &me.call) {
            return Err("That is your own callsign".into());
        }
        if !plausible(&his) {
            return Err(format!("“{his}” can't be a callsign: a decoding error"));
        }
        let mut q = Self::new(me, Step::Grid);
        q.his = his;
        q.contest = contest;
        q.sent = Some(report(snr));
        q.grid = h.grid.unwrap_or_default();
        if h.to.is_some_and(|to| same(&to, &me.call)) {
            match said(text) {
                Said::Call => q.go(q.reply(), at),
                Said::RogerGrid => q.go(Step::RogerBye, at),
                Said::Report(n) => {
                    q.rcvd = Some(n);
                    q.go(Step::RogerReport, at);
                }
                _ => {}
            }
        }
        Ok(q)
    }

    /// Call it only as long as it is heard.
    pub fn automatic(mut self) -> Self {
        self.automatic = true;
        self
    }

    /// Whether it may give way to a station that calls us: nobody chose this
    /// one, and it has not answered.
    pub fn may_wait(&self) -> bool {
        self.automatic && !self.answered
    }

    /// Give up after sending any message so often without an answer.
    pub fn send_at_most(&mut self, most: u32) {
        self.most = most;
    }

    /// Go on with a QSO that was given up, if `text` to us does. A station
    /// often answers only when it is done with others.
    pub fn resume(&mut self, text: &str, snr: i32, at: i64) -> bool {
        use Step::*;
        let fits = match said(text) {
            Said::Call if self.contest.is_empty() => matches!(self.step, Grid | Report),
            Said::Call => self.step == Grid || self.step == RogerReport && self.rcvd.is_none(),
            Said::RogerGrid => matches!(self.step, Grid | RogerBye),
            Said::Report(_) => matches!(self.step, Grid | Report | RogerReport),
            // Also when it did not hear our RR73.
            Said::Roger(_) => matches!(self.step, Report | RogerBye),
            Said::RogerBye | Said::Bye => self.step == RogerReport,
            Said::Other => false,
        };
        if !fits || self.again >= AGAIN {
            return false;
        }
        self.again += 1;
        self.over = None;
        self.tries = 0;
        self.hear(std::iter::once((text, snr)), at);
        true
    }

    /// The other station, once there is one.
    pub fn his(&self) -> &str {
        &self.his
    }

    pub fn tries(&self) -> (u32, u32) {
        (self.tries, self.limit())
    }

    /// What a station gets that calls us.
    fn reply(&self) -> Step {
        match self.contest {
            "" => Step::Report,
            _ => Step::RogerReport,
        }
    }

    fn limit(&self) -> u32 {
        match self.step {
            Step::Cq => CQ_CALLS,
            _ => self.most,
        }
    }

    fn go(&mut self, step: Step, at: i64) {
        self.answered = true;
        self.began.get_or_insert(at);
        // The other side repeats: it did not hear us. That counts too.
        if self.step != step {
            self.step = step;
            self.tries = 0;
        }
    }

    fn complete(&mut self, at: i64) {
        // Without a report it was the locator that was confirmed.
        let locators = self.rcvd.is_none();
        if let (None, Some(sent)) = (&self.contact, self.sent) {
            self.contact = Some(Contact {
                call: self.his.clone(),
                grid: self.grid.clone(),
                sent,
                rcvd: self.rcvd.unwrap_or(0),
                locators,
                began: self.began.unwrap_or(at),
                ended: at,
            });
        }
    }

    /// The contact, once, as soon as both sides have confirmed it.
    pub fn take_contact(&mut self) -> Option<Contact> {
        // Kept: a repeated message must not log it again.
        let c = self.contact.as_mut()?;
        let new = c.clone();
        let first = !c.call.is_empty();
        c.call.clear();
        first.then_some(new)
    }

    /// Both have their report, but the RR73 did not go out completely.
    pub fn almost(&mut self, at: i64) -> Option<Contact> {
        if self.step != Step::RogerBye {
            return None;
        }
        self.complete(at);
        self.take_contact()
    }

    /// What was heard in the period after ours, as text and strength; `at`
    /// is its start.
    pub fn hear<'a>(&mut self, list: impl Iterator<Item = (&'a str, i32)>, at: i64) {
        let list: Vec<_> = list.map(|(t, snr)| (t, snr, Heard::parse(t))).collect();
        let to_me = |h: &Heard| h.to.as_ref().is_some_and(|to| same(to, &self.me.call));
        if self.step == Step::Cq {
            // The strongest of those who answer.
            let first = list
                .iter()
                .filter(|(t, _, h)| {
                    to_me(h)
                        && h.call.as_ref().is_some_and(|c| plausible(c))
                        && matches!(said(t), Said::Call | Said::Report(_))
                })
                .max_by_key(|(_, snr, _)| *snr);
            let Some((_, _, h)) = first else { return };
            self.his = h.call.clone().unwrap_or_default();
            self.grid.clear();
        }
        let from_him = |h: &Heard| h.call.as_ref().is_some_and(|c| same(c, &self.his));
        let Some((text, snr, h)) = list
            .iter()
            .filter(|(_, _, h)| from_him(h))
            .max_by_key(|(_, _, h)| to_me(h))
        else {
            self.silent += 1;
            // No repetition: the RR73 was heard.
            if self.step == Step::RogerBye && self.tries > 0 {
                self.over = Some(String::new());
            }
            return;
        };
        self.silent = 0;
        if !to_me(h) {
            let busy = !matches!(said(text), Said::RogerBye | Said::Bye);
            // A callsign that is only known as a hash: ours would be known.
            let hidden = text.starts_with("<...>") && said(text) != Said::Call;
            let to = h.to.clone().or(hidden.then(|| "someone else".into()));
            if let (false, Some(to), true) = (self.answered, to, busy) {
                self.over = Some(format!("{} answered {to}", self.his));
            } else if self.step == Step::RogerBye && self.tries > 0 {
                self.over = Some(String::new());
            }
            return;
        }
        if let Some(g) = &h.grid {
            self.grid = g.clone();
        }
        let snr = report(*snr);
        match said(text) {
            Said::Call if matches!(self.step, Step::Cq | Step::Grid | Step::Report) => {
                self.sent = Some(snr);
                self.go(self.reply(), at);
            }
            // Whoever calls CQ in a contest expects no report.
            Said::RogerGrid if matches!(self.step, Step::Grid | Step::RogerBye) => {
                self.sent = Some(snr);
                self.go(Step::RogerBye, at);
            }
            Said::Report(n) => {
                if self.step != Step::RogerReport {
                    self.sent = Some(snr);
                }
                self.rcvd = Some(n);
                self.go(Step::RogerReport, at);
            }
            Said::Roger(n) if matches!(self.step, Step::Report | Step::RogerBye) => {
                self.rcvd = Some(n);
                self.go(Step::RogerBye, at);
            }
            Said::RogerBye if self.step == Step::RogerReport => {
                self.go(Step::Bye, at);
                self.complete(at);
                // No 73 in a contest: the next one waits.
                if self.rcvd.is_none() {
                    self.over = Some(String::new());
                }
            }
            Said::Bye if matches!(self.step, Step::RogerReport | Step::RogerBye) => {
                self.complete(at);
                self.over = Some(String::new());
            }
            _ => {}
        }
    }

    /// What to send next: ways to write it, the best first. Not all of them
    /// can carry every callsign. The error is why there is nothing; empty
    /// after a complete QSO.
    pub fn message(&self) -> Result<Vec<String>, String> {
        if let Some(why) = &self.over {
            return Err(why.clone());
        }
        let waits = self.automatic && self.step == Step::Grid;
        if waits && self.silent >= SILENT {
            return Err(format!("{} is not heard any more", self.his));
        }
        if self.tries >= self.limit() {
            return Err(match self.step {
                Step::Cq => "Nobody answered the CQ".into(),
                Step::RogerBye | Step::Bye => String::new(),
                _ => format!("{} does not answer", self.his),
            });
        }
        let (h, m, g) = (&self.his, &self.me.call, &self.me.grid);
        let g = &g[..g.len().min(4)];
        let n = self.sent.unwrap_or(0);
        let last = match self.step {
            Step::Cq if self.contest.is_empty() => {
                return Ok(vec![format!("CQ {m} {g}"), format!("CQ {m}")])
            }
            Step::Cq => return Ok(vec![format!("CQ {} {m} {g}", self.contest)]),
            Step::Grid => {
                return Ok(vec![
                    format!("{h} {m} {g}"),
                    format!("<{h}> {m} {g}"),
                    format!("<{h}> {m}"),
                ])
            }
            Step::Report => format!("{n:+03}"),
            Step::RogerReport if self.rcvd.is_none() => format!("R {g}"),
            Step::RogerReport => format!("R{n:+03}"),
            Step::RogerBye => "RR73".into(),
            Step::Bye => "73".into(),
        };
        Ok(vec![
            format!("{h} {m} {last}"),
            format!("<{h}> {m} {last}"),
            format!("{h} <{m}> {last}"),
        ])
    }

    /// The message went out in the period that began at `at`.
    pub fn sent(&mut self, at: i64) {
        self.tries += 1;
        match self.step {
            Step::Cq => {}
            Step::RogerBye => self.complete(at),
            Step::Bye => self.over = Some(String::new()),
            _ => {
                self.began.get_or_insert(at);
            }
        }
    }
}

/// Whether a message to us starts a QSO as usual. Others are decoding errors,
/// or belong to a contest.
pub fn is_call(text: &str) -> bool {
    said(text) == Said::Call
}

/// Whether a message to us starts a QSO with a report, without a locator.
pub fn is_report(text: &str) -> bool {
    matches!(said(text), Said::Report(_))
}

/// Stations that call CQ and may be answered without asking the operator,
/// the strongest first: not those who look for a region or a contest.
pub fn callers<'a>(
    me: &Station,
    list: impl Iterator<Item = (&'a str, i32)>,
) -> Vec<(&'a str, i32, String)> {
    const FOR_ALL: [&str; 5] = ["POTA", "SOTA", "WWFF", "IOTA", "QRP"];
    let mut all: Vec<_> = list
        .filter_map(|(text, snr)| {
            let h = Heard::parse(text);
            let call = h
                .call
                .filter(|c| h.cq && plausible(c) && !same(c, &me.call))?;
            let next = text.split_whitespace().nth(1)?;
            let bare = next.trim_matches(['<', '>']);
            (same(bare, &call) || FOR_ALL.contains(&next)).then_some((text, snr, call))
        })
        .collect();
    all.sort_by_key(|(_, snr, _)| -snr);
    all
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn me() -> Station {
        Station {
            call: "DL1ABC".into(),
            grid: "JN58TD".into(),
        }
    }

    fn step(q: &mut Qso, heard: &[(&str, i32)], at: i64) -> String {
        q.hear(heard.iter().copied(), at);
        match q.message() {
            Ok(t) => {
                q.sent(at + 15_000);
                t[0].clone()
            }
            Err(why) => format!("over: {why}"),
        }
    }

    #[test]
    fn a_contest_with_locators() {
        // Calling CQ.
        let mut q = Qso::cq_contest(&me(), "TEST");
        assert_eq!(step(&mut q, &[], 0), "CQ TEST DL1ABC JN58");
        let call = [("DL1ABC K1XYZ FN42", -9)];
        assert_eq!(step(&mut q, &call, 15_000), "K1XYZ DL1ABC R JN58");
        // It did not hear that.
        assert_eq!(step(&mut q, &call, 45_000), "K1XYZ DL1ABC R JN58");
        let bye = [("DL1ABC K1XYZ RR73", -9)];
        assert_eq!(step(&mut q, &bye, 75_000), "over: ");
        let c = q.take_contact().unwrap();
        assert_eq!((&*c.call, &*c.grid, c.locators), ("K1XYZ", "FN42", true));
        assert_eq!((c.sent, c.began, c.ended), (-9, 15_000, 75_000));

        // Answering one, also without a contest of our own.
        for contest in ["TEST", ""] {
            let cq = "CQ TEST K1XYZ FN42";
            let mut q = Qso::answer_contest(&me(), contest, cq, -5, 0).unwrap();
            assert_eq!(step(&mut q, &[], 0), "K1XYZ DL1ABC JN58");
            let roger = [("DL1ABC K1XYZ R FN42", -7)];
            assert_eq!(step(&mut q, &roger, 30_000), "K1XYZ DL1ABC RR73");
            assert!(q.take_contact().unwrap().locators);
            // It did not hear that: once more, but it is logged once.
            assert_eq!(step(&mut q, &roger, 60_000), "K1XYZ DL1ABC RR73");
            assert!(q.take_contact().is_none());
            assert_eq!(step(&mut q, &[], 90_000), "over: ");
        }
    }

    #[test]
    fn a_station_that_is_not_in_the_contest() {
        // It sends reports, and gets them.
        let mut q = Qso::cq_contest(&me(), "WW");
        assert_eq!(step(&mut q, &[], 0), "CQ WW DL1ABC JN58");
        let call = [("DL1ABC K1XYZ FN42", -9)];
        assert_eq!(step(&mut q, &call, 15_000), "K1XYZ DL1ABC R JN58");
        let report = [("DL1ABC K1XYZ -11", -9)];
        assert_eq!(step(&mut q, &report, 45_000), "K1XYZ DL1ABC R-09");
        let bye = [("DL1ABC K1XYZ RR73", -9)];
        assert_eq!(step(&mut q, &bye, 75_000), "K1XYZ DL1ABC 73");
        let c = q.take_contact().unwrap();
        assert_eq!((c.rcvd, c.locators), (-11, false));
    }

    #[test]
    fn answers_a_cq() {
        let mut q = Qso::answer(&me(), "CQ DX K1XYZ FN42", -5, 0).unwrap();
        assert_eq!(step(&mut q, &[], 0), "K1XYZ DL1ABC JN58");
        // Not heard yet; he calls CQ again.
        let again = [("CQ DX K1XYZ FN42", -6), ("DL9XX K2AA -01", 3)];
        assert_eq!(step(&mut q, &again, 30_000), "K1XYZ DL1ABC JN58");
        let r = [("DL1ABC K1XYZ -12", -7)];
        assert_eq!(step(&mut q, &r, 60_000), "K1XYZ DL1ABC R-07");
        // He did not hear that: the report stays the same.
        let r = [("DL1ABC K1XYZ -12", -9)];
        assert_eq!(step(&mut q, &r, 90_000), "K1XYZ DL1ABC R-07");
        assert_eq!(q.take_contact(), None);
        let r = [("DL1ABC K1XYZ RR73", -7)];
        assert_eq!(step(&mut q, &r, 120_000), "K1XYZ DL1ABC 73");
        let c = q.take_contact().unwrap();
        assert_eq!((c.call.as_str(), c.grid.as_str()), ("K1XYZ", "FN42"));
        assert_eq!((c.sent, c.rcvd), (-7, -12));
        assert_eq!((c.began, c.ended), (15_000, 120_000));
        assert_eq!(q.take_contact(), None);
        assert_eq!(step(&mut q, &[], 150_000), "over: ");
    }

    #[test]
    fn calls_cq_and_takes_the_strongest() {
        let mut q = Qso::cq(&me());
        assert_eq!(step(&mut q, &[("CQ K1XYZ FN42", 9)], 0), "CQ DL1ABC JN58");
        let calls = [
            ("DL1ABC K1XYZ FN42", -15),
            ("DL1ABC G4AAA IO91", -3),
            ("DL1ABC 0F1ZYI/P CE14", 10),
            ("DL1ABC F5BB R-10", 12),
        ];
        assert_eq!(step(&mut q, &calls, 30_000), "G4AAA DL1ABC -03");
        assert_eq!(q.his(), "G4AAA");
        let r = [("DL1ABC G4AAA R+02", -4), ("DL1ABC K1XYZ FN42", 5)];
        assert_eq!(step(&mut q, &r, 60_000), "G4AAA DL1ABC RR73");
        assert_eq!(q.take_contact().unwrap().rcvd, 2);
        // He did not hear the RR73.
        assert_eq!(step(&mut q, &r, 90_000), "G4AAA DL1ABC RR73");
        assert_eq!(q.take_contact(), None);
        assert_eq!(step(&mut q, &[], 120_000), "over: ");
    }

    #[test]
    fn gives_up() {
        let mut q = Qso::cq(&me());
        for _ in 0..CQ_CALLS {
            assert_eq!(step(&mut q, &[], 0), "CQ DL1ABC JN58");
        }
        assert_eq!(step(&mut q, &[], 0), "over: Nobody answered the CQ");
        let mut q = Qso::answer(&me(), "CQ K1XYZ FN42", 0, 0).unwrap();
        for _ in 0..CALLS {
            step(&mut q, &[], 0);
        }
        assert_eq!(step(&mut q, &[], 0), "over: K1XYZ does not answer");
        // The operator wants fewer, for each message.
        let mut q = Qso::answer(&me(), "CQ K1XYZ FN42", 0, 0).unwrap();
        q.send_at_most(2);
        step(&mut q, &[], 0);
        step(&mut q, &[], 0);
        assert_eq!(step(&mut q, &[], 0), "over: K1XYZ does not answer");
        assert!(q.resume("DL1ABC K1XYZ -10", 0, 0));
        step(&mut q, &[], 0);
        assert_eq!(step(&mut q, &[], 0), "K1XYZ DL1ABC R+00");
        assert_eq!(step(&mut q, &[], 0), "over: K1XYZ does not answer");
        // Repeating forever ends as well.
        let mut q = Qso::answer(&me(), "DL1ABC K1XYZ -10", 0, 0).unwrap();
        let r = [("DL1ABC K1XYZ -10", 0)];
        for _ in 0..CALLS {
            assert_eq!(step(&mut q, &r, 0), "K1XYZ DL1ABC R+00");
        }
        assert_eq!(step(&mut q, &r, 0), "over: K1XYZ does not answer");
        assert_eq!(q.take_contact(), None);
    }

    #[test]
    fn stops_when_he_answers_someone_else() {
        let mut q = Qso::answer(&me(), "CQ K1XYZ FN42", 0, 0).unwrap();
        step(&mut q, &[], 0);
        // The end of the QSO before is no reason.
        let r = [("G4AAA K1XYZ RR73", 0)];
        assert_eq!(step(&mut q, &r, 0), "K1XYZ DL1ABC JN58");
        let r = [("G4AAA K1XYZ -03", 0)];
        assert_eq!(step(&mut q, &r, 0), "over: K1XYZ answered G4AAA");
        let mut q = Qso::answer(&me(), "CQ K1XYZ FN42", 0, 0).unwrap();
        step(&mut q, &[], 0);
        let r = [("<...> K1XYZ R+03", 0)];
        assert_eq!(step(&mut q, &r, 0), "over: K1XYZ answered someone else");
    }

    #[test]
    fn answers_who_calls_us() {
        let next = |text| {
            let q = Qso::answer(&me(), text, -8, 0).unwrap();
            q.message().unwrap()[0].clone()
        };
        assert_eq!(next("DL1ABC K1XYZ FN42"), "K1XYZ DL1ABC -08");
        assert_eq!(next("DL1ABC K1XYZ +03"), "K1XYZ DL1ABC R-08");
        assert_eq!(next("G4AAA K1XYZ RR73"), "K1XYZ DL1ABC JN58");
        for bad in ["TNX BOB 73 GL", "CQ DL1ABC JN58", "MR1SQV 0F1ZYI/P CE14"] {
            assert!(Qso::answer(&me(), bad, 0, 0).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_station_called_automatically_must_be_heard() {
        let mut q = Qso::answer(&me(), "CQ K1XYZ FN42", 0, 0)
            .unwrap()
            .automatic();
        step(&mut q, &[], 0);
        step(&mut q, &[], 0);
        // It is heard again: that counts from the start.
        step(&mut q, &[("CQ K1XYZ FN42", 0)], 0);
        step(&mut q, &[], 0);
        assert_eq!(step(&mut q, &[], 0), "K1XYZ DL1ABC JN58");
        assert_eq!(step(&mut q, &[], 0), "over: K1XYZ is not heard any more");
        // It was: now it answers.
        assert!(q.resume("DL1ABC K1XYZ -12", -7, 0));
        assert_eq!(q.message().unwrap()[0], "K1XYZ DL1ABC R-07");
    }

    #[test]
    fn goes_on_where_it_was_given_up() {
        // It was with someone else first.
        let mut q = Qso::answer(&me(), "CQ K1XYZ FN42", -3, 0).unwrap();
        step(&mut q, &[], 0);
        step(&mut q, &[("G4AAA K1XYZ -03", 0)], 0);
        assert!(q.message().is_err());
        assert!(!q.resume("DL1ABC K1XYZ RR73", -7, 0));
        assert!(q.resume("DL1ABC K1XYZ -12", -7, 0));
        assert_eq!(step(&mut q, &[], 0), "K1XYZ DL1ABC R-07");
        // Our RR73 was not heard. The QSO counts once.
        let mut q = Qso::answer(&me(), "DL1ABC K1XYZ FN42", -3, 0).unwrap();
        step(&mut q, &[], 0);
        step(&mut q, &[("DL1ABC K1XYZ R-12", 0)], 0);
        assert!(q.take_contact().is_some());
        assert_eq!(step(&mut q, &[], 0), "over: ");
        for _ in 0..AGAIN {
            assert!(q.resume("DL1ABC K1XYZ R-12", 0, 0));
            assert_eq!(step(&mut q, &[], 0), "K1XYZ DL1ABC RR73");
            assert_eq!(q.take_contact(), None);
            assert_eq!(step(&mut q, &[], 0), "over: ");
        }
        // Not forever.
        assert!(!q.resume("DL1ABC K1XYZ R-12", 0, 0));
    }

    #[test]
    fn picks_who_may_be_called_automatically() {
        let list = [
            ("CQ K1XYZ FN42", -10),
            ("CQ POTA W1AW FN31", -2),
            ("CQ DX JA1XYZ PM95", 5),
            ("CQ TEST G4AAA IO91", 6),
            ("CQ 0F1ZYI CE14", 7),
            ("CQ DL1ABC JN58", 8),
            ("K1XYZ F5BB JN18", 9),
        ];
        let got = callers(&me(), list.into_iter());
        let calls: Vec<_> = got.iter().map(|c| c.2.as_str()).collect();
        assert_eq!(calls, ["W1AW", "K1XYZ"]);
    }
}
