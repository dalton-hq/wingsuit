//! Compute the requested fields from the verified image, never model text.
use super::Format;

enum Field {
    Dimensions { height_first: bool },
    Width,
    Height,
    Orientation,
    Ratio,
    Format,
    Bytes,
}

pub(super) struct Properties {
    fields: Vec<Field>,
    concise: bool,
}

impl Properties {
    pub(super) fn parse(words: &[&str]) -> Option<Self> {
        let has = |options: &[&str]| words.iter().any(|word| options.contains(word));
        let mut fields = Vec::new();
        let width = words.iter().position(|w| matches!(*w, "width" | "wide"));
        let height = words.iter().position(|w| matches!(*w, "height" | "tall"));
        if has(&["dimensions", "resolution"])
            || width.is_some() && height.is_some()
            || words.windows(2).any(|w| w == ["pixel", "size"])
        {
            fields.push(Field::Dimensions {
                height_first: matches!((width,height),(Some(w),Some(h)) if h<w),
            });
        } else if width.is_some() {
            fields.push(Field::Width);
        } else if height.is_some() {
            fields.push(Field::Height);
        } else if has(&["pixels"]) {
            fields.push(Field::Dimensions {
                height_first: false,
            });
        }
        if has(&[
            "orientation",
            "portrait",
            "landscape",
            "horizontal",
            "vertical",
        ]) {
            fields.push(Field::Orientation);
        }
        if words.windows(2).any(|w| w == ["aspect", "ratio"]) {
            fields.push(Field::Ratio);
        }
        if has(&["format"]) {
            fields.push(Field::Format);
        }
        if has(&["bytes"]) || words.windows(2).any(|w| w == ["file", "size"]) {
            fields.push(Field::Bytes);
        }
        // Distinguish “open just that image” from “just its dimensions”.
        let property = |word: &&str| {
            matches!(
                *word,
                "orientation"
                    | "dimensions"
                    | "ratio"
                    | "size"
                    | "width"
                    | "height"
                    | "resolution"
                    | "format"
                    | "pixels"
                    | "bytes"
            )
        };
        let concise = words.iter().enumerate().any(|(i, w)| {
            matches!(*w, "only" | "just")
                && (words[..i].last().is_some_and(property)
                    || words[i + 1..].iter().take(4).any(property))
        }) || words.windows(2).any(|w| w == ["nothing", "else"]);
        (!fields.is_empty()).then_some(Self { fields, concise })
    }

    pub(super) fn render(
        &self,
        name: &str,
        format: Format,
        bytes: usize,
        (w, h): (u32, u32),
    ) -> String {
        let shape = match w.cmp(&h) {
            std::cmp::Ordering::Greater => "landscape",
            std::cmp::Ordering::Equal => "square",
            std::cmp::Ordering::Less => "portrait",
        };
        let values = self
            .fields
            .iter()
            .map(|field| match field {
                Field::Dimensions { height_first: true } => format!("{h} × {w}"),
                Field::Dimensions {
                    height_first: false,
                } => format!("{w} × {h}"),
                Field::Width => w.to_string(),
                Field::Height => h.to_string(),
                Field::Orientation => shape.to_string(),
                Field::Ratio => {
                    let (mut a, mut b) = (w, h);
                    while b != 0 {
                        (a, b) = (b, a % b);
                    }
                    format!("{}:{}", w / a, h / a)
                }
                Field::Format => format.name().to_ascii_uppercase(),
                Field::Bytes => bytes.to_string(),
            })
            .collect::<Vec<_>>();
        if self.concise {
            return values.join(", ");
        }
        let mut parts = vec![shape.to_owned(), format!("{w} × {h} pixels")];
        for (field, value) in self.fields.iter().zip(values) {
            match field {
                Field::Ratio | Field::Format => parts.push(value),
                Field::Bytes => parts.push(format!("{value} bytes")),
                _ => {}
            }
        }
        format!("{name} is {}. I opened it in Preview.", parts.join(", "))
    }
}
