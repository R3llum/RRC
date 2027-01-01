//! Save states. Each part lists what it holds once, and that serves to measure, save and load.

/// Something that a save state holds.
pub trait Field {
    /// Hands every value that changes during play to `state`, in an order that never changes.
    fn transfer(&mut self, state: &mut State);
}

enum Work<'a> {
    Measure,
    Save(&'a mut [u8]),
    Load(&'a [u8]),
}

pub struct State<'a> {
    work: Work<'a>,
    at: usize,
}

impl<'a> State<'a> {
    #[must_use]
    pub const fn measure() -> Self {
        Self {
            work: Work::Measure,
            at: 0,
        }
    }

    pub const fn save(bytes: &'a mut [u8]) -> Self {
        Self {
            work: Work::Save(bytes),
            at: 0,
        }
    }

    #[must_use]
    pub const fn load(bytes: &'a [u8]) -> Self {
        Self {
            work: Work::Load(bytes),
            at: 0,
        }
    }

    /// Bytes transferred so far.
    #[must_use]
    pub const fn size(&self) -> usize {
        self.at
    }

    #[must_use]
    pub const fn is_loading(&self) -> bool {
        matches!(self.work, Work::Load(_))
    }

    /// Transfers plain bytes. What does not fit in the buffer is left alone.
    pub fn bytes(&mut self, bytes: &mut [u8]) {
        let range = self.at..self.at + bytes.len();
        self.at = range.end;
        match &mut self.work {
            Work::Measure => {}
            Work::Save(buffer) => {
                if let Some(place) = buffer.get_mut(range) {
                    place.copy_from_slice(bytes);
                }
            }
            Work::Load(buffer) => {
                if let Some(place) = buffer.get(range) {
                    bytes.copy_from_slice(place);
                }
            }
        }
    }

    pub fn all(&mut self, fields: &mut [&mut dyn Field]) {
        for field in fields {
            field.transfer(self);
        }
    }
}

impl Field for u8 {
    fn transfer(&mut self, state: &mut State) {
        state.bytes(std::slice::from_mut(self));
    }
}

impl Field for bool {
    fn transfer(&mut self, state: &mut State) {
        let mut byte = u8::from(*self);
        byte.transfer(state);
        *self = byte != 0;
    }
}

impl Field for u16 {
    fn transfer(&mut self, state: &mut State) {
        let mut bytes = self.to_le_bytes();
        state.bytes(&mut bytes);
        *self = Self::from_le_bytes(bytes);
    }
}

impl Field for i16 {
    fn transfer(&mut self, state: &mut State) {
        let mut value = self.cast_unsigned();
        value.transfer(state);
        *self = value.cast_signed();
    }
}

impl Field for u32 {
    fn transfer(&mut self, state: &mut State) {
        let mut bytes = self.to_le_bytes();
        state.bytes(&mut bytes);
        *self = Self::from_le_bytes(bytes);
    }
}

impl Field for i32 {
    fn transfer(&mut self, state: &mut State) {
        let mut value = self.cast_unsigned();
        value.transfer(state);
        *self = value.cast_signed();
    }
}

impl Field for u64 {
    fn transfer(&mut self, state: &mut State) {
        let mut bytes = self.to_le_bytes();
        state.bytes(&mut bytes);
        *self = Self::from_le_bytes(bytes);
    }
}

impl Field for Option<u8> {
    fn transfer(&mut self, state: &mut State) {
        let (mut there, mut value) = (self.is_some(), self.unwrap_or(0));
        state.all(&mut [&mut there, &mut value]);
        *self = there.then_some(value);
    }
}

impl<T: Field, const N: usize> Field for [T; N] {
    fn transfer(&mut self, state: &mut State) {
        for field in self {
            field.transfer(state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_saved_comes_back() {
        let mut fields = ([1u16, 2, 3], Some(4u8), true, -5i32, 1u64 << 40);
        let transfer = |fields: &mut ([u16; 3], Option<u8>, bool, i32, u64), state: &mut State| {
            let (a, b, c, d, e) = fields;
            state.all(&mut [a, b, c, d, e]);
            state.size()
        };
        let before = fields;
        let mut bytes = vec![0; transfer(&mut fields, &mut State::measure())];
        transfer(&mut fields, &mut State::save(&mut bytes));
        fields = ([0; 3], None, false, 0, 0);
        transfer(&mut fields, &mut State::load(&bytes));
        assert_eq!(fields, before);
    }
}
