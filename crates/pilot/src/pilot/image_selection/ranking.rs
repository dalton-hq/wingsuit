//! For a structured revision register, resolve filters against whole cell
//! values, then rank locally. A malformed or tied register cannot fall back
//! to a guessed filename.
use super::Format;

#[derive(Clone, Copy)]
pub(super) enum Order {
    Newest,
    Oldest,
}

impl Order {
    pub(super) fn parse(words: &[&str]) -> Option<Self> {
        if words
            .iter()
            .any(|w| matches!(*w, "latest" | "newest" | "highest"))
            || words.windows(2).any(|w| w == ["most", "recent"])
        {
            Some(Self::Newest)
        } else if words
            .iter()
            .any(|w| matches!(*w, "earliest" | "oldest" | "lowest"))
        {
            Some(Self::Oldest)
        } else {
            None
        }
    }

    pub(super) fn select<'a>(
        &self,
        request: &str,
        body: &'a str,
        names: &[&str],
        format: Option<Format>,
    ) -> Option<&'a str> {
        let lines: Vec<_> = body
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let row = lines
            .iter()
            .position(|l| names.iter().any(|n| l.contains(n)))?;
        let split = [" / ", "|", "\t", ",", ";"]
            .into_iter()
            .find(|s| lines[row].contains(s))?;
        let cells = |line: &'a str| line.split(split).map(str::trim).collect::<Vec<_>>();
        let header = cells(lines[row.checked_sub(1)?]);
        if !(3..=12).contains(&header.len()) {
            return None;
        }
        let mut ordinal = header.iter().enumerate().filter(|(_, heading)| {
            heading.split_whitespace().any(|s| {
                matches!(
                    s.to_ascii_lowercase().as_str(),
                    "revision" | "version" | "rev" | "edition" | "release"
                )
            })
        });
        let (index, _) = ordinal.next()?;
        if ordinal.next().is_some() {
            return None;
        }
        let rows = lines[row..]
            .iter()
            .map(|line| cells(line))
            .collect::<Vec<_>>();
        if rows.len() != names.len()
            || rows
                .iter()
                .any(|r| r.len() != header.len() || r.iter().any(|s| s.is_empty()))
        {
            return None;
        }
        let mut files = rows[0]
            .iter()
            .enumerate()
            .filter(|(_, s)| Format::of(s).is_some());
        let (file_col, _) = files.next()?;
        if files.next().is_some() || index == file_col {
            return None;
        }
        let query = format!(" {} ", crate::text::words(request));
        let mut filters = Vec::new();
        for col in 0..header.len() {
            if col == index || col == file_col {
                continue;
            }
            let mut matched = None;
            for row in &rows {
                let key = crate::text::words(row[col]);
                if !key.is_empty() && query.contains(&format!(" {key} ")) {
                    if matched.as_ref().is_some_and(|previous| previous != &key) {
                        return None;
                    }
                    matched = Some(key);
                }
            }
            // No inferred grouping or status. Every filter dimension must
            // come from the user's request rather than the order of rows.
            filters.push((col, matched?));
        }
        let mut ranked = vec![];
        for row in &rows {
            let kind = Format::of(row[file_col])?;
            let number = row[index].strip_prefix(['v', 'V']).unwrap_or(row[index]);
            if !number.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let revision = number.parse::<u64>().ok()?;
            if format.is_none_or(|f| kind == f)
                && filters
                    .iter()
                    .all(|(col, key)| crate::text::words(row[*col]) == *key)
            {
                ranked.push((revision, row[file_col]));
            }
        }
        let best = match self {
            Self::Newest => ranked.iter().max_by_key(|r| r.0)?,
            Self::Oldest => ranked.iter().min_by_key(|r| r.0)?,
        };
        (ranked.iter().filter(|r| r.0 == best.0).count() == 1).then_some(best.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const DATA: &str = "File | Stage | Placement | Rev\nold.jpg | Signed | Header | v9\nnew.png | Signed | Header | v10\nother.jpg | Signed | Sidebar | v50\nmock.png | Proposed | Header | v15";
    #[test]
    fn ranks_numerically_with_reordered_columns_and_rejects_malformed_version_numbers() {
        let choose = |body: &str, order: Order, format| {
            let names = crate::pilot::image_selection::choices(body).unwrap();
            order
                .select("newest signed image for the header", body, &names, format)
                .map(str::to_string)
        };
        assert_eq!(
            choose(DATA, Order::Newest, None).as_deref(),
            Some("new.png")
        );
        assert_eq!(
            choose(DATA, Order::Oldest, None).as_deref(),
            Some("old.jpg")
        );
        assert_eq!(
            choose(DATA, Order::Newest, Some(Format::Jpeg)).as_deref(),
            Some("old.jpg")
        );
        for bad in ["vv10", "v+10", "+10", "10.5", "10?", "10b"] {
            assert_eq!(
                choose(&DATA.replace("v10", bad), Order::Newest, None),
                None,
                "{bad}"
            );
        }
    }
}
