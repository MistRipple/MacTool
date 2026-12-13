#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    Zh,
    En,
}
impl Lang {
    pub const fn pick<'a>(self, zh: &'a str, en: &'a str) -> &'a str {
        match self {
            Self::Zh => zh,
            Self::En => en,
        }
    }
    pub const fn t<'a>(self, zh: &'a str, en: &'a str) -> &'a str {
        self.pick(zh, en)
    }
}
