//! Loadout row encodings: the pretty-printed size of each row, the rows'
//! fingerprint and the edits a loadout write applies.

use super::*;

/// Count the public pretty form and hash compact canonical JSON without an expanded buffer.
pub(in crate::local_state) fn loadouts_fingerprint(
    rows: &[Loadout],
) -> Result<(usize, ContentDigest), serde_json::Error> {
    struct Fingerprint {
        hash: Sha256,
    }
    impl io::Write for Fingerprint {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.hash.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let written_len = rows.iter().try_fold(2usize, add_row_bytes)?;
    let mut fingerprint = Fingerprint {
        hash: Sha256::new(),
    };
    {
        let mut writer = io::BufWriter::with_capacity(64 * 1024, &mut fingerprint);
        serde_json::to_writer(&mut writer, rows)?;
        io::Write::flush(&mut writer).map_err(serde_json::Error::io)?;
    }
    Ok((written_len, fingerprint.hash.finalize().into()))
}

fn add_row_bytes(bytes: usize, row: &Loadout) -> Result<usize, serde_json::Error> {
    row_bytes(row).map(|row| bytes + row)
}

/// How many bytes `row` adds to the pretty-printed loadouts array: the row
/// as it is printed one level deep, plus its indentation and separator.
/// The array's own brackets take two bytes whatever it holds, so a file of
/// rows `r` is exactly `2 + Σ row_bytes(r)` bytes long.
pub(in crate::local_state) fn row_bytes(row: &Loadout) -> Result<usize, serde_json::Error> {
    // A one-row array prints as `[\n  ` + the row one level deep + `\n]`,
    // the row plus six bytes. In any array a row costs itself plus four
    // (its `[\n  ` or `,\n  ` lead-in), and the closing `\n]` with nothing
    // before it is the two the brackets take: so the one-row array minus
    // two is the row's share.
    // The public layout is fixed by Loadout's serializer. Count its punctuation
    // directly, but let serde encode strings so all JSON escapes and UTF-8 agree.
    let mut count = Count(b",\n  {\n    \"name\": ,\n    \"worn\": ,\n    \"carry\": \n  }".len());
    serde_json::to_writer(&mut count, &row.name)?;
    worn_bytes(row, &mut count)?;
    carry_bytes(row, &mut count)?;
    unassigned_bytes(row, &mut count)?;
    Ok(count.0)
}

struct Count(usize);

impl io::Write for Count {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn worn_bytes(row: &Loadout, count: &mut Count) -> Result<(), serde_json::Error> {
    if row.worn.is_empty() {
        count.0 += b"{}".len();
        return Ok(());
    }
    count.0 += b"{\n    }".len();
    for (index, (slot, item)) in row.worn.iter().enumerate() {
        count.0 += usize::from(index != 0) + b"\n      ".len() + b": ".len();
        serde_json::to_writer(&mut *count, slot)?;
        serde_json::to_writer(&mut *count, item)?;
    }
    Ok(())
}

fn carry_bytes(row: &Loadout, count: &mut Count) -> Result<(), serde_json::Error> {
    if row.carry.is_empty() {
        count.0 += b"[]".len();
        return Ok(());
    }
    count.0 += b"[\n    ]".len();
    for (index, entry) in row.carry.iter().enumerate() {
        count.0 += usize::from(index != 0)
            + b"\n      {\n        \"item\": ".len()
            + b",\n        \"qty\": \n      }".len()
            + if entry.qty < 10 {
                1
            } else {
                entry.qty.ilog10() as usize + 1
            };
        serde_json::to_writer(&mut *count, &entry.item)?;
    }
    Ok(())
}

fn unassigned_bytes(row: &Loadout, count: &mut Count) -> Result<(), serde_json::Error> {
    if row.unassigned.is_empty() {
        return Ok(());
    }
    count.0 += b",\n    \"unassigned\": [\n    ]".len();
    for (index, item) in row.unassigned.iter().enumerate() {
        count.0 += usize::from(index != 0) + b"\n      ".len();
        serde_json::to_writer(&mut *count, item)?;
    }
    Ok(())
}

/// Why [`apply_loadout_edit`] refused a rename.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::local_state) enum RenameRefusal {
    /// No row is called the rename's `from`.
    MissingSource,
    /// Another row already has the new name.
    NameTaken,
}

/// Apply `edit` to `rows`: an upsert replaces the row of the same name or
/// appends; a removal drops the row of that name; a rename replaces the
/// row called `from` where it stands. A removal that names no row leaves
/// the rows as they are, and the write settles as the idempotent no-op it
/// is. A rename never inserts a row: one whose source is gone, or whose
/// new name another row has, is refused and nothing changes. The rows'
/// names are their own (a read refuses a file whose rows share a name
/// until the service has renamed them apart, and no edit gives two rows
/// one name), so every edit names at most one row.
pub(in crate::local_state) fn apply_loadout_edit(
    rows: &[Loadout],
    edit: &LoadoutEdit,
) -> Result<Vec<Loadout>, RenameRefusal> {
    match edit.op() {
        LoadoutOp::Upsert(loadout) => Ok(upsert_rows(rows, loadout)),
        LoadoutOp::Remove { name } => Ok(rows
            .iter()
            .filter(|row| row.name != *name)
            .cloned()
            .collect()),
        LoadoutOp::Rename { from, loadout } => {
            let at = rows
                .iter()
                .position(|row| row.name == *from)
                .ok_or(RenameRefusal::MissingSource)?;
            if rows.iter().any(|row| row.name == loadout.name) {
                return Err(RenameRefusal::NameTaken);
            }
            Ok(replace_at(rows, at, loadout))
        }
    }
}

fn upsert_rows(rows: &[Loadout], loadout: &Loadout) -> Vec<Loadout> {
    let at = rows.iter().position(|row| row.name == loadout.name);
    let mut next = Vec::with_capacity(rows.len() + usize::from(at.is_none()));
    next.extend(
        rows.iter()
            .enumerate()
            .map(|(index, row)| if Some(index) == at { loadout } else { row })
            .cloned(),
    );
    if at.is_none() {
        next.push(loadout.clone());
    }
    next
}

fn replace_at(rows: &[Loadout], at: usize, loadout: &Loadout) -> Vec<Loadout> {
    rows.iter()
        .enumerate()
        .map(|(index, row)| if index == at { loadout } else { row })
        .cloned()
        .collect()
}
