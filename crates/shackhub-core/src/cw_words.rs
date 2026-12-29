//! Words that are common on the bands in CW. People leave gaps of any length;
//! these words help to tell where one ends, see `split`.

use std::collections::HashSet;
use std::sync::LazyLock;

/// English, German, Italian, French and Spanish, as people send them.
const WORDS: &str = "
CQ DE DX TEST QRZ UR URS RST RPRT REPORT NAME OP QTH TNX TKS THX TU FER CALL ES HW CPY COPY OM DR
GM GA GE GN GD MNI FB UFB QSO QSL QSOS QSLS VIA BURO DIRECT LOTW EQSL PSE AGN RPT WX TEMP ANT ANTS RIG
TRX PWR WATTS WATT INFO INFOS HR HRS HERE CUL CUAGN CU BCNU GL BK KN SK AR HI HIHI SRI WELL SIG SIGS
SNDS SOLID NR ABT BEST VY WKD WRK WRKG RX TX RCVR QRL QRM QRN QRO QRP QRT QRS QRQ QRV QRX QSB QSK QSY
599 5NN 579 589 569 559 55N 57N 58N 54N 339 449 73 88 77 44 88S 73S
SOTA POTA IOTA WWFF REF SKCC FISTS CWOPS CWT HST AGCW DOK LOC GRID CLUB YOTA YL XYL HAM HAMS OPS
BEAM DIPOLE LOOP VERT VERTICAL YAGI WIRE DOUBLET LONGWIRE GP EFHW INV VEE MAGLOOP TUNER ELECRAFT ICOM
YAESU KENWOOD KEY KEYER PADDLE BUG STRAIGHT KEYED AMP DBL MTR MTRS METERS HIGH
THE AND TO OF FOR FROM IN IS IT ON AT MY ME WE YOU YOUR ALL WITH HAVE HAS HAD WAS ARE BE NOT BUT NOW
THIS THAT THEN WHEN WILL CAN VERY NICE GOOD GREAT MEET AGAIN SOON TODAY DAY DAYS NIGHT MORNING EVENING
AFTERNOON HAPPY NEW YEAR YEARS XMAS CHRISTMAS MERRY SEASON WEEK TIME YRS OLD AGE RETIRED FAMILY STAY
SAFE HEALTH HEALTHY THANKS THANK FIRST LAST ONLY ALSO JUST BACK HOME WORK HOUSE GARDEN CITY NEAR NORTH
SOUTH EAST WEST SUNNY CLOUDY RAIN RAINY SNOW COLD WARM WIND WINDY FOG FOGGY CLEAR DEGREES DEG LIKE
MONDAY TUESDAY WEDNESDAY THURSDAY FRIDAY SATURDAY SUNDAY JANUARY FEBRUARY MARCH APRIL JUNE JULY AUGUST
SEPTEMBER OCTOBER NOVEMBER DECEMBER YESTERDAY TOMORROW MAYBE ABOUT ABOVE AFTER BEFORE BETTER BETWEEN
ANOTHER ALWAYS BECAUSE COULD WOULD SHOULD THERE THEY THEM THEIR WHERE WHICH WHILE WHAT WERE BEEN ONE TWO
THREE FOUR FIVE TEN MINUS PLUS USING RUNNING WORKING WORKED HOMEBREW KIT INVERTED ANTENNA TOWER POWER
TRANSCEIVER RECEIVER LISTEN HEARD HEAR SAME SOME MORE MUCH MANY THINK KNOW LONG LONDON BERLIN ROMA PARIS
SIGNAL STRONG WEAK BAND CONDX COND SHACK RADIO EMAIL OUT SEE HOPE LUCK ENJOY FINE OK
UND ICH DU DIE DER DAS IST MIT AUF FUER VON HIER MEIN MEINE DEIN NICHT AUCH NOCH SEHR GUT GUTEN GUTE
ALLES GUTES NEUES JAHR JAHRE TAG MORGEN ABEND ZEIT DANKE VIELEN DANK BIS BALD WIEDER SCHOEN SCHON WETTER
SONNE REGEN SCHNEE GRAD NAHE BEI JA NEIN HABE HAST WAR WUENSCHE FROHE FROHES WEIHNACHTEN FAMILIE RUTSCH
MONTAG DIENSTAG MITTWOCH DONNERSTAG FREITAG SAMSTAG SONNTAG GESTERN HEUTE GLEICH MEHR FAHREN DICH MICH
MIR DIR WIR IHR SIE SIND ABER ODER WENN DANN DASS EIN EINE EINEN KEINE JETZT IMMER WAS WIE WAR WERDE
WIRD NACH UEBER UNTER STADT WOCHE WOCHENENDE ANTENNE LEISTUNG VIEL VIELE SPASS ERFOLG GESUNDHEIT
GRUSS GRUESSE LIEBER HERZLICHEN AWDH AWDS TSCHUESS
IL MIO NOME BUON BUONA BUONE GIORNO SERA ANNO NUOVO FESTE NATALE AUGURI CIAO GRAZIE CARO PER CON NON
SONO SEI DEL DELLA ALLA PROSSIMA COSE CI SENTIAMO TEMPO SOLE BELLO UN UNA DI TUTTO BENE ANCHE FAMIGLIA
BONJOUR BONSOIR BONNE BON ANNEE JOUR MERCI POUR MON NOM EST LES DES AVEC SUR ICI CHER AMI TRES BIEN
SOLEIL PLUIE FAMILLE MATIN SOIR AU REVOIR BIENTOT NOEL MEILLEURS VOEUX SANTE VOUS TOI ET
HOLA BUENOS BUENAS DIAS TARDES NOCHES GRACIAS POR MUY FELIZ NAVIDAD ANO AMIGO SALUDOS SUERTE NOMBRE EL
";

/// The most usual ones. They are sent so often that one that seems to be there
/// mostly is.
const USUAL: &str = "
CQ DE TU UR ES GM GA GE GD DR OM FB TNX TKS TEST 5NN 599 73 RST QTH BK KN PSE CPY QRZ RR 55N 579 559 NAME
";

static OFTEN: LazyLock<HashSet<&str>> = LazyLock::new(|| USUAL.split_whitespace().collect());
static KNOWN: LazyLock<HashSet<&str>> = LazyLock::new(|| WORDS.split_whitespace().collect());

/// What a word that is known counts, by its length, against how clear the gaps
/// are. Short ones are found by chance in many others.
const COUNTS: [f32; 7] = [0.0, 0.0, 0.2, 0.5, 1.12, 1.4, 1.68];
/// The same for the most usual ones.
const OFTEN_COUNTS: [f32; 5] = [0.0, 0.0, 0.9, 1.3, 1.5];
/// A callsign is hardly ever found by chance.
const CALL: f32 = 2.4;
/// Hardly anyone sends a letter alone.
const ALONE: f32 = 0.7;
/// Short words that nobody knows are mostly pieces.
const PIECE: f32 = 0.5;
/// An unreadable character mostly belongs to what is beside it, and what is
/// left without it is no callsign: `*B5B`.
const UNREAD: f32 = 3.0;
/// No word is longer.
const LONGEST: usize = 14;

/// Whether something is a callsign.
pub enum Guess {
    Yes,
    Maybe,
    No,
}

/// How clearly a gap ends a word: more than 0 if it is longer than `usual`,
/// the shortest gap between two words.
pub fn clearly(gap: f32, usual: f32) -> f32 {
    2.0 * (gap / usual).ln()
}

/// Splits characters into words, each with how clearly the gap after it ends
/// a word.
pub fn split(all: &[(char, f32)], call: impl Fn(&str) -> Guess) -> Vec<String> {
    // Of the best way to split what comes before each character: how good it
    // is, and where its last word begins.
    let mut best = vec![(0.0f32, 0usize)];
    for to in 1..=all.len() {
        let mut ends = all[to - 1].1.clamp(-2.0, 2.0);
        let unread = all[to - 1].0 == '*' || all.get(to).is_some_and(|c| c.0 == '*');
        if unread && ends <= 0.0 {
            ends -= UNREAD;
        }
        let mut inside = 0.0;
        let mut word = String::new();
        let mut top = (f32::MIN, 0);
        for from in (to.saturating_sub(LONGEST)..to).rev() {
            if from + 1 < to {
                inside -= all[from].1.clamp(-2.0, 2.0);
            }
            word.insert(0, all[from].0);
            let n = to - from;
            let good = match call(&word) {
                _ if matches!(word.as_str(), "=" | "+") => 0.0,
                // These signs stand alone.
                _ if word.contains(['=', '+']) => -2.0 * ALONE,
                _ if "AKRU".contains(word.as_str()) => -ALONE / 2.0,
                _ if n == 1 => -ALONE,
                _ if OFTEN.contains(word.as_str()) => OFTEN_COUNTS[n.min(4)],
                _ if KNOWN.contains(word.as_str()) => COUNTS[n.min(6)],
                // `DE OK2PSC` is not `DEO K2PSC`.
                Guess::Yes => CALL + 0.15 * (n as f32 - 5.0),
                Guess::Maybe => CALL - 0.5,
                Guess::No if n <= 3 => -PIECE,
                Guess::No => 0.0,
            };
            let sum = best[from].0 + ends + inside + good;
            if sum > top.0 {
                top = (sum, from);
            }
        }
        best.push(top);
    }
    let mut out = Vec::new();
    let mut to = all.len();
    while to > 0 {
        let from = best[to].1;
        out.push(all[from..to].iter().map(|c| c.0).collect());
        to = from;
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A space is a gap of `word` dits, all others have `letter` dits, and `_`
    /// is one of 4.6 that may be both.
    fn sent(text: &str, letter: f32, word: f32) -> String {
        let usual = (letter * word).sqrt();
        let mut all: Vec<(char, f32)> = Vec::new();
        for c in text.chars() {
            match (c, all.last_mut()) {
                (' ', Some(l)) => l.1 = 2.0 * clearly(word, usual),
                ('_', Some(l)) => l.1 = 0.0,
                _ => all.push((c, 2.0 * clearly(letter, usual))),
            }
        }
        let call = |w: &str| match w {
            "IV3VZR" | "OK1ZEP" => Guess::Yes,
            "OK2PSC" | "K2PSC" | "B5B" => Guess::Yes,
            "YO0YOTA" => Guess::Maybe,
            _ => Guess::No,
        };
        split(&all, call).join(" ")
    }

    #[test]
    fn words_help_where_gaps_are_unclear() {
        for (text, right) in [
            ("DE_IV_3_V_ZR_K", "DE IV3VZR K"),
            ("BUON_AN_NO_NU_O_VO", "BUON ANNO NUOVO"),
            ("CQ_CQ_DE_OK1_ZEP", "CQ CQ DE OK1ZEP"),
            ("DE_YO0YOT_A_YO0YOTA", "DE YO0YOTA YO0YOTA"),
            ("DE_O_K2PSC_TU_5NN", "DE OK2PSC TU 5NN"),
            ("TEST_DE *_B5B", "TEST DE *B5B"),
            ("GM_DR_OM_TNX_FER_CALL", "GM DR OM TNX FER CALL"),
        ] {
            assert_eq!(sent(text, 3.0, 7.0), right);
        }
    }

    /// Words that have others in them, and letters that could belong to the
    /// word beside them.
    #[test]
    fn clear_gaps_always_win() {
        for text in [
            "FORGET WITHIN INTO TOGETHER ANDY HANSON HISTORY ALLAN",
            "NAME IS PETE R UR RST 5 NN K",
            "THEY CAN NOT SEE A DX STATION",
            "HAVE NICE HOLIDAYS = HW CPY? + IV3VZR DE OK1ZEP K",
            "UR RST 599 K AND YOTAS",
        ] {
            assert_eq!(sent(text, 3.0, 7.0), text);
        }
    }
}
