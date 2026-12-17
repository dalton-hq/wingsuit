//! Keep explicit units attached to their indexed measurements. A converted
//! amount has its own ID, so a repeated magnitude cannot imply a conversion.
use super::SCALE;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Unit {
    Plain,
    Clock,
    Minutes,
    Hours,
    Seconds,
    Kilograms,
    Grams,
    Kilometres,
    Metres,
    Centimetres,
    Millimetres,
    Inches,
    Square(&'static str),
    Litres,
    Millilitres,
    Currency(char),
    Percent,
}

impl Unit {
    pub(super) fn read(raw: &str, next: Option<&str>, clock: bool) -> Self {
        if clock {
            return Self::Clock;
        }
        let token = raw.trim_matches(['[', ']', '"', '.', ';', ',', '!', '?', '*', '†', '‡']);
        if let Some(symbol @ ('$' | '€' | '£')) = token.chars().next() {
            return Self::Currency(symbol);
        }
        if token.ends_with('%') {
            return Self::Percent;
        }
        let unit = next
            .unwrap_or("")
            .trim_end_matches(['.', ',', ';', '!', ')', ':', '?']);
        match unit.to_ascii_lowercase().as_str() {
            "min" | "mins" | "minute" | "minutes" => Self::Minutes,
            "h" | "hr" | "hrs" | "hour" | "hours" => Self::Hours,
            "s" | "sec" | "secs" | "second" | "seconds" => Self::Seconds,
            "kg" | "kilograms" | "kilogram" => Self::Kilograms,
            "g" | "grams" | "gram" => Self::Grams,
            "km" | "kilometres" | "kilometers" | "kilometer" | "kilometre" => Self::Kilometres,
            "m" | "metres" | "meters" | "meter" | "metre" => Self::Metres,
            "cm" | "centimeter" | "centimeters" | "centimetre" | "centimetres" => Self::Centimetres,
            "mm" | "millimeter" | "millimeters" | "millimetre" | "millimetres" => Self::Millimetres,
            "inch" | "inches" => Self::Inches,
            "l" | "litres" | "liters" | "liter" | "litre" => Self::Litres,
            "ml" | "millilitres" | "milliliters" => Self::Millilitres,
            "usd" => Self::Currency('$'),
            "eur" => Self::Currency('€'),
            "gbp" => Self::Currency('£'),
            _ => Self::Plain,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Plain => "",
            Self::Clock => "clock",
            Self::Minutes => "minutes",
            Self::Hours => "hours",
            Self::Seconds => "seconds",
            Self::Kilograms => "kg",
            Self::Grams => "g",
            Self::Kilometres => "km",
            Self::Metres => "m",
            Self::Centimetres => "cm",
            Self::Millimetres => "mm",
            Self::Inches => "inches",
            Self::Square(unit) => unit,
            Self::Litres => "L",
            Self::Millilitres => "mL",
            Self::Currency('$') => "$",
            Self::Currency('€') => "€",
            Self::Currency(_) => "£",
            Self::Percent => "%",
        }
    }

    pub(super) fn equivalent(self, value: i128) -> Option<(i128, Self)> {
        Some(match self {
            Self::Kilograms => (value.checked_mul(1_000)?, Self::Grams),
            Self::Kilometres => (value.checked_mul(1_000)?, Self::Metres),
            Self::Litres => (value.checked_mul(1_000)?, Self::Millilitres),
            Self::Hours => (value.checked_mul(60)?, Self::Minutes),
            Self::Seconds if value % (60 * SCALE) == 0 => (value / 60, Self::Minutes),
            Self::Percent if value % 100 == 0 => (value / 100, Self::Plain),
            _ => return None,
        })
    }

    pub(super) fn compatible(self, other: Self) -> bool {
        self == other
            || (!matches!(
                self,
                Self::Clock | Self::Minutes | Self::Hours | Self::Seconds
            ) && !matches!(
                other,
                Self::Clock | Self::Minutes | Self::Hours | Self::Seconds
            ) && (self == Self::Plain || other == Self::Plain))
    }

    /// A repeated formula must have unambiguous units in every record.
    pub(super) fn record_operation(self, op: &str, other: Self) -> bool {
        use Unit::*;
        match (self, op, other) {
            (Plain, "*", _) | (_, "*" | "/" | "//" | "ceildiv", Plain) => true,
            (Metres | Centimetres | Millimetres | Inches, "*", _) => self == other,
            (_, "*", _) => false,
            _ => self == other,
        }
    }

    pub(super) fn combine(self, op: &str, other: Self) -> Option<Self> {
        use Unit::*;
        match (self, op, other) {
            (Clock, "-" | "until", Clock) => Some(Minutes),
            (Clock, "min" | "max", Clock) | (Clock, "+" | "-", Minutes) | (Minutes, "+", Clock) => {
                Some(Clock)
            }
            (Clock, _, _) | (_, _, Clock) | (_, "until", _) => None,
            (Currency(a), _, Currency(b)) if a != b => None,
            (_, "percent", _) if self == other => Some(Percent),
            (Metres, "*", Metres) => Some(Square("m²")),
            (Centimetres, "*", Centimetres) => Some(Square("cm²")),
            (Millimetres, "*", Millimetres) => Some(Square("mm²")),
            (Inches, "*", Inches) => Some(Square("in²")),
            (_, "+" | "-" | "min" | "max" | "%", _) => self
                .compatible(other)
                .then_some(if self == other { self } else { Plain }),
            // Scalar counts scale a known duration. Ratios of two like
            // measurements, including rounded whole-count division, do not.
            (u, "*" | "/", Plain) | (Plain, "*", u) => Some(u),
            (_, "/" | "//" | "ceildiv", _) if self.compatible(other) => Some(Plain),
            // Products without a known resulting unit cannot offset clocks.
            (_, "*", _) => Some(Plain),
            _ => None,
        }
    }
}
