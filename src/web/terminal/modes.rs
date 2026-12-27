const ESCAPE: u8 = 0x1b;
const BELL: u8 = 0x07;
/// A longer sequence is none, or its end was lost. One with text can have what sai copies.
const MAX_SEQUENCE: usize = 256;
const MAX_TEXT: usize = 1 << 20;
const MAX_TITLE: usize = 4096;
/// More than any program turns on. A file can have any number of them, and each output has to cost little.
const MAX_MODES: usize = 64;
const ALTERNATE_SCREEN: u16 = 1049;

/// What a terminal that joins later has to hear before it can show what comes next.
#[derive(Default)]
pub struct Modes {
    /// The private modes that were turned on or off, such as the alternate screen, with the last change at the end.
    changed: Vec<(u16, bool)>,
    /// The sequence that has set the title.
    title: Vec<u8>,
    /// The start of a sequence whose end has not come yet.
    unfinished: Vec<u8>,
}

impl Modes {
    /// Follows the output of the program. Returns whether it has cleared the screen, as before it draws everything again.
    pub fn follow(&mut self, output: &[u8]) -> bool {
        let mut is_cleared = false;
        for &byte in output {
            let is_cut = self.unfinished.last() == Some(&ESCAPE) && is_text(&self.unfinished) && byte != b'\\';
            if is_cut {
                self.unfinished = vec![ESCAPE];
            } else if byte == ESCAPE && !is_text(&self.unfinished) {
                self.unfinished.clear();
            } else if self.unfinished.is_empty() {
                continue;
            }
            self.unfinished.push(byte);
            let max = if is_text(&self.unfinished) { MAX_TEXT } else { MAX_SEQUENCE };
            if is_finished(&self.unfinished) || self.unfinished.len() > max {
                let sequence = std::mem::take(&mut self.unfinished);
                is_cleared |= self.finish(sequence);
            }
        }
        is_cleared
    }

    fn finish(&mut self, sequence: Vec<u8>) -> bool {
        match sequence.as_slice() {
            [ESCAPE, b'c'] => *self = Self::default(),
            [ESCAPE, b']', b'0' | b'2', b';', ..] if sequence.len() <= MAX_TITLE => self.title = sequence,
            [ESCAPE, b'[', b'?', numbers @ .., end @ (b'h' | b'l')] => {
                for number in String::from_utf8_lossy(numbers).split(';').filter_map(|number| number.parse().ok()) {
                    self.changed.retain(|(changed, _)| *changed != number);
                    self.changed.push((number, *end == b'h'));
                }
                self.changed.drain(..self.changed.len().saturating_sub(MAX_MODES));
            }
            [ESCAPE, b'[', b'2', b'J'] => return true,
            _ => {}
        }
        false
    }

    /// The sequences that bring a new terminal to the same state.
    pub fn sequences(&self) -> Vec<u8> {
        let modes = self.changed.iter().map(|(number, is_on)| format!("\x1b[?{number}{}", if *is_on { 'h' } else { 'l' }));
        [modes.collect::<String>().as_bytes(), &self.title, &self.unfinished].concat()
    }
}

/// The end of the output, and the modes that were on before it. Together, they bring a tab that joins later to the same state.
pub struct Past {
    before: Modes,
    output: Vec<u8>,
    now: Modes,
    /// How much of the output stays at least, in bytes.
    max: usize,
}

impl Past {
    pub fn new(max: usize) -> Self {
        Self { before: Modes::default(), output: Vec::new(), now: Modes::default(), max }
    }

    /// Returns whether this output has cleared the screen.
    pub fn follow(&mut self, output: &[u8]) -> bool {
        self.output.extend_from_slice(output);
        // Only at twice the length, because each cut moves the rest.
        if self.output.len() > 2 * self.max {
            let cut = self.output.len() - self.max;
            let end_of_line = self.output[cut..].iter().position(|byte| *byte == b'\n').map_or(0, |at| at + 1);
            self.before.follow(&self.output[..cut + end_of_line]);
            self.output.drain(..cut + end_of_line);
        }
        self.now.follow(output)
    }

    pub fn output(&self) -> Vec<u8> {
        [self.before.sequences(), self.output.clone()].concat()
    }

    /// Whether a program such as an editor has the whole screen. It draws everything again when the size changes.
    pub fn fills_screen(&self) -> bool {
        self.now.changed.iter().any(|(number, is_on)| *is_on && *number == ALTERNATE_SCREEN)
    }
}

/// Whether the sequence contains text, such as a title. An escape character only starts its end.
fn is_text(sequence: &[u8]) -> bool {
    matches!(sequence, [ESCAPE, b']' | b'P' | b'X' | b'^' | b'_', ..])
}

fn is_finished(sequence: &[u8]) -> bool {
    match sequence {
        [] | [ESCAPE] => false,
        [.., ESCAPE, b'\\'] => true,
        _ if is_text(sequence) => sequence.ends_with(&[BELL]),
        [ESCAPE, b'['] => false,
        [ESCAPE, b'[', .., last] => (0x40..=0x7e).contains(last),
        // Such as the choice of a character set, which has one more character.
        [.., last] => !(0x20..=0x2f).contains(last),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_later_terminal_gets_what_is_on_in_the_order_of_its_changes() {
        let mut modes = Modes::default();
        modes.follow("\x1b(B\x1b[?25l\x1b[?1049h\x1b[?1000;1006hé\x1b[1;31mred\x1b[?1000l\x1b[?25h".as_bytes());
        assert_eq!(modes.sequences(), b"\x1b[?1049h\x1b[?1006h\x1b[?1000l\x1b[?25h");

        assert!(!modes.follow(b"\x1b]0;first\x07\x1b[K\x1b[J"));
        assert!(modes.follow(b"\x1b]2;second\x1b\\\x1b[2J"));
        assert!(modes.sequences().ends_with(b"\x1b[?25h\x1b]2;second\x1b\\"));

        modes.follow(b"\x1bc");
        assert_eq!(modes.sequences(), b"");
    }

    #[test]
    fn the_end_of_a_long_output_stays_from_the_start_of_a_line() {
        let mut past = Past::new(100);
        past.follow(b"\x1b[?2004h\x1b[?1049hfull");
        assert!(past.fills_screen());
        past.follow(b"\x1b[?1049l");
        for number in 0..1000 {
            past.follow(format!("line {number}\r\n").as_bytes());
        }
        let output = String::from_utf8(past.output()).unwrap();
        let (modes, lines) = output.split_at(output.find("line").unwrap());
        assert_eq!(modes, "\x1b[?2004h\x1b[?1049l");
        assert!(lines.ends_with("line 998\r\nline 999\r\n") && (90..=200).contains(&lines.len()), "{lines}");
        assert!(!past.fills_screen());

        // Without a line, such as from a program that fills the screen, the length still has a limit.
        past.follow(&[b'a'; 1000]);
        assert!(past.output().len() < 250);
        // sai keeps only its modes.
        let mut past = Past::new(0);
        past.follow(b"\x1b[?1049htext");
        assert_eq!(past.output(), b"\x1b[?1049h");
    }

    #[test]
    fn no_output_costs_much_time_or_space() {
        let mut random = 1u64;
        let mut next = move || {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            random >> 33
        };
        let one: Vec<String> = (0..300_000).map(|number| number.to_string()).collect();
        let many: String = (0..200_000).map(|number| format!("\x1b[?{}h", number % 70_000)).collect();
        let symbols = b"\x1b[]?;0129hlPX^_c\\\x07J\n";
        let hostile = [
            format!("\x1b[?{}h", one.join(";")).into_bytes(),
            many.into_bytes(),
            format!("\x1b]0;{}", "a".repeat(3 << 20)).into_bytes(),
            format!("\x1b]2;{}\x07", "a".repeat(900_000)).into_bytes(),
            (0..3 << 20).map(|_| next() as u8).collect(),
            (0..3 << 20).map(|_| symbols[next() as usize % symbols.len()]).collect(),
            b"\x1b[?1049h\x1b]".repeat(300_000),
        ];
        for output in hostile {
            let (started, start) = (std::time::Instant::now(), String::from_utf8_lossy(&output[..12]).into_owned());
            let mut past = Past::new(256 << 10);
            output.chunks(4096).for_each(|part| {
                past.follow(part);
            });
            assert!(past.output().len() < 2 << 20, "{start:?}");
            // In a debug build, a computer that has much to do needs less than a second.
            assert!(started.elapsed().as_secs() < 10, "{start:?} took {:?}", started.elapsed());

            // What comes after it counts as always.
            past.follow(b"\x1b\\\x1b[?1049h\x1b[?2004h\x1b[?1049l");
            assert!(String::from_utf8_lossy(&past.now.sequences()).ends_with("\x1b[?2004h\x1b[?1049l"), "{start:?}");
        }
    }

    #[test]
    fn output_can_be_cut_anywhere() {
        let output = b"a\x1b[?1049h\x1b]0;[?7l\x1b\\\x1b[?2004hb\x1b[31\x1b]0;cut\x1b[?1006h";
        let mut whole = Modes::default();
        whole.follow(output);
        for at in 0..output.len() {
            let mut modes = Modes::default();
            modes.follow(&output[..at]);
            let mut later = Modes::default();
            later.follow(&modes.sequences());
            for modes in [&mut modes, &mut later] {
                modes.follow(&output[at..]);
                assert_eq!(modes.sequences(), whole.sequences(), "{at}");
            }
        }
    }
}
