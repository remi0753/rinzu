//! Timing is disabled in the standalone compiler.
pub(crate) struct Span;

pub(crate) fn span(_phase: &'static str) -> Span {
    Span
}

impl Span {
    pub(crate) fn detail(self, _detail: &str) -> Self {
        self
    }

    pub(crate) fn set_counter(&mut self, _name: &str, _value: u64) {}
}
