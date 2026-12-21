//! Three-wire cartridge clock. Calendar and divider live in the host RTC
//! region; the bus transaction (including latched output) rewinds with CPU state.

const SECOND: u32 = 1 << 24;
const HOUR24: u8 = 0x40;
const SCK: u8 = 1;
const SIO: u8 = 2;
const CS: u8 = 4;

pub(crate) const STORAGE_BYTES: usize = 12;

#[derive(Debug)]
struct Clock {
    date: [u8; 7],
    control: u8,
    fraction: u32,
}

fn days(year: u8, month: u8) -> u8 {
    match month {
        2 if year.is_multiple_of(4) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn valid([y, m, d, w, h, min, s]: [u8; 7]) -> bool {
    y < 100
        && (1..=12).contains(&m)
        && (1..=days(y, m)).contains(&d)
        && w < 7
        && h < 24
        && min < 60
        && s < 60
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            date: [0, 1, 1, 6, 0, 0, 0],
            control: HOUR24,
            fraction: 0,
        }
    }
}

impl Clock {
    fn tick(&mut self) {
        let [year, month, day, weekday, hour, minute, second] = &mut self.date;
        for (field, limit) in [(second, 60), (minute, 60), (hour, 24)] {
            *field += 1;
            if *field < limit {
                return;
            }
            *field = 0;
        }
        *weekday = (*weekday + 1) % 7;
        *day += 1;
        if *day > days(*year, *month) {
            *day = 1;
            *month += 1;
            if *month == 13 {
                *month = 1;
                *year = (*year + 1) % 100;
            }
        }
    }

    fn latch(&self) -> [u8; 7] {
        let mut result = self.date.map(|v| (v / 10) << 4 | (v % 10));
        if self.control & HOUR24 == 0 {
            let hour = self.date[4];
            let h = hour % 12;
            result[4] = (h / 10) << 4 | (h % 10) | if hour >= 12 { 0x80 } else { 0 };
        }
        result
    }

    fn set(&mut self, mut bytes: [u8; 7], time_only: bool) {
        let pm = self.control & HOUR24 == 0 && bytes[4] & 0x80 != 0;
        if pm {
            bytes[4] &= 0x7f;
        }
        let mut date = self.date;
        for i in (if time_only { 4 } else { 0 })..7 {
            let b = bytes[i];
            if b & 15 > 9 || b >> 4 > 9 {
                return;
            }
            date[i] = (b >> 4) * 10 + (b & 15);
        }
        if self.control & HOUR24 == 0 {
            if date[4] >= 12 {
                return;
            }
            if pm {
                date[4] += 12;
            }
        }
        if valid(date) {
            self.date = date;
            self.fraction = 0;
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Rtc {
    clock: Clock,
    last: i64,
    readable: bool,
    direction: u8,
    pins: u8,
    command: u8,
    shift: u8,
    bit: u8,
    index: usize,
    buffer: [u8; 7],
}

crate::state::record!(Rtc {
    last, readable, direction, pins, command, shift, bit, index, buffer
} skip { clock } check |r| r.last >= 0 && r.direction <= 15 && r.pins <= 15
    && r.index < 7 && r.bit < 8 && matches!(r.command, 0 | 0x62..=0x67));

impl Rtc {
    pub(crate) fn detect(rom: &[u8]) -> Option<Self> {
        rom.windows(11)
            .step_by(4)
            .any(|tag| tag.starts_with(b"SIIRTC_V") && tag[8..].iter().all(u8::is_ascii_digit))
            .then(Self::default)
    }

    pub(crate) fn import(&mut self, bytes: [u8; STORAGE_BYTES]) {
        let [y, m, d, w, h, min, s, control, a, b, c, version] = bytes;
        let date = [y, m, d, w, h, min, s];
        self.clock = if version == 1 && valid(date) {
            Clock {
                date,
                control,
                fraction: u32::from_le_bytes([a, b, c, 0]),
            }
        } else {
            Clock::default()
        };
    }

    pub(crate) fn export(&self) -> [u8; STORAGE_BYTES] {
        let [y, m, d, w, h, min, s] = self.clock.date;
        let [a, b, c, _] = self.clock.fraction.to_le_bytes();
        [y, m, d, w, h, min, s, self.clock.control, a, b, c, 1]
    }

    pub(crate) fn reset(&mut self) {
        *self = Self {
            clock: std::mem::take(&mut self.clock),
            ..Self::default()
        };
    }

    pub(crate) fn valid_at(&self, now: i64) -> bool {
        self.last.abs_diff(now) <= super::CYCLES_PER_FRAME as u64
    }

    pub(crate) fn advance(&mut self, now: i64) {
        // Synced every frame. Restore validates that the anchor is nearby.
        let elapsed = now.saturating_sub(self.last).max(0) as u64;
        self.last = now;
        let cycles = u64::from(self.clock.fraction) + elapsed;
        self.clock.fraction = (cycles % u64::from(SECOND)) as u32;
        for _ in 0..cycles / u64::from(SECOND) {
            self.clock.tick();
        }
    }

    pub(crate) fn read(&self, offset: u32) -> Option<u16> {
        if !self.readable {
            return None;
        }
        match offset {
            0xc4 => Some(self.pins.into()),
            0xc6 => Some(self.direction.into()),
            0xc8 => Some(1),
            _ => None,
        }
    }

    pub(crate) fn write(&mut self, offset: u32, value: u16, now: i64) {
        match offset {
            0xc8 => self.readable = value & 1 != 0,
            0xc6 => self.direction = value as u8 & 15,
            0xc4 => {
                let old = self.pins;
                self.pins = old & !self.direction | value as u8 & self.direction;
                if self.pins & CS == 0 {
                    self.command = 0;
                    self.shift = 0;
                    self.buffer = [0; 7];
                    self.bit = 0;
                    self.index = 0;
                } else if old & (CS | SCK) == CS && self.pins & SCK != 0 {
                    self.advance(now);
                    self.transfer(old & SIO != 0);
                }
            }
            _ => {}
        }
    }

    fn transfer(&mut self, input: bool) {
        if self.command & 1 == 0 {
            self.shift |= u8::from(input) << self.bit;
        } else if self.direction & SIO == 0 {
            let out = (self.buffer[self.index] >> self.bit) & 1;
            self.pins = (self.pins & !SIO) | (out << 1);
        }
        self.bit = (self.bit + 1) % 8;
        if self.bit != 0 {
            return;
        }
        let byte = std::mem::take(&mut self.shift);
        if self.command == 0 {
            // Command is normally MSB-first, payload always LSB-first.
            let cmd = if byte >> 4 == 6 {
                byte
            } else {
                byte.reverse_bits()
            };
            match cmd {
                0x60 => self.clock.control = 0,
                0x62..=0x67 => {
                    self.command = cmd;
                    self.index = if cmd >= 0x66 { 4 } else { 0 };
                    if cmd == 0x63 {
                        self.buffer[0] = self.clock.control;
                    } else if cmd & 1 != 0 {
                        self.buffer = self.clock.latch();
                    }
                }
                _ => {}
            }
            return;
        }
        if self.command & 1 == 0 {
            self.buffer[self.index] = byte;
        }
        self.index += 1;
        if self.index == 7 || self.command <= 0x63 {
            match self.command {
                0x62 => self.clock.control = byte,
                0x64 | 0x66 => self.clock.set(self.buffer, self.command == 0x66),
                _ => {}
            }
            self.buffer = [0; 7];
            self.command = 0;
            self.index = 0;
        }
    }
}
