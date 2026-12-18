//! Concrete `struct_param` and `db_*` table/row query commands for `rs2vm::sim`.

use crate::program::ConfigValue;

use super::exec::Runner;
use super::trace::SimStop;

const STRING_TYPE: u8 = b's';

impl Runner<'_> {
    pub(super) fn exec_struct_or_db(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "struct_param" => self.cmd_struct_param()?,
            "db_find" => self.cmd_db_find(false)?,
            "db_find_with_count" => self.cmd_db_find(true)?,
            "db_listall" => self.cmd_db_listall(false)?,
            "db_listall_with_count" => self.cmd_db_listall(true)?,
            "db_findnext" => self.cmd_db_findnext(),
            "db_getfield" => self.cmd_db_getfield()?,
            "db_getfieldcount" => self.cmd_db_getfieldcount()?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn cmd_struct_param(&mut self) -> Result<(), SimStop> {
        let [struct_id, param] = self.pop_ints::<2>()?;
        let found = self
            .program
            .packs
            .structs
            .get(&struct_id)
            .and_then(|s| s.params.get(&param));
        self.push_param_value(param, found);
        Ok(())
    }

    fn cmd_db_find(&mut self, with_count: bool) -> Result<(), SimStop> {
        let packed = self.pop_int()?;
        let table_id = (packed >> 12) & 0xffff;
        let col = ((packed >> 4) & 0x7f) as usize;
        let tuple_idx = (packed & 0xf) - 1;
        let types = self
            .program
            .packs
            .dbtables
            .get(&table_id)
            .and_then(|t| t.types.get(col))
            .cloned()
            .unwrap_or_default();
        let needle_ty = if tuple_idx >= 0 {
            types.get(tuple_idx as usize).copied().unwrap_or(b'i')
        } else {
            types.first().copied().unwrap_or(b'i')
        };
        let needle = if needle_ty == STRING_TYPE {
            ConfigValue::Text(self.pop_str()?.into_boxed_str())
        } else {
            ConfigValue::Int(self.pop_int()?)
        };
        let mut matches = Vec::new();
        for (&row_id, row) in &self.program.packs.dbrows {
            if row.table_id != table_id {
                continue;
            }
            if row_matches_column(row, col, tuple_idx, &needle) {
                matches.push(row_id);
            }
        }
        self.db_query_rows = matches;
        self.db_query_pos = 0;
        if with_count {
            self.push_int(self.db_query_rows.len() as i32);
        }
        Ok(())
    }

    fn cmd_db_listall(&mut self, with_count: bool) -> Result<(), SimStop> {
        let table_id = self.pop_int()?;
        self.db_query_rows = self
            .program
            .packs
            .dbrows
            .iter()
            .filter(|(_, r)| r.table_id == table_id)
            .map(|(&id, _)| id)
            .collect();
        self.db_query_pos = 0;
        if with_count {
            self.push_int(self.db_query_rows.len() as i32);
        }
        Ok(())
    }

    fn cmd_db_findnext(&mut self) {
        if let Some(&row_id) = self.db_query_rows.get(self.db_query_pos) {
            self.db_query_pos += 1;
            self.push_int(row_id);
        } else {
            self.push_int(-1);
        }
    }

    fn cmd_db_getfield(&mut self) -> Result<(), SimStop> {
        let [row_id, packed, list_idx] = self.pop_ints::<3>()?;
        let table_id = (packed >> 12) & 0xffff;
        let col = ((packed >> 4) & 0x7f) as usize;
        let tuple_idx = (packed & 0xf) - 1;
        let col_types = self
            .program
            .packs
            .dbtables
            .get(&table_id)
            .and_then(|t| t.types.get(col))
            .cloned()
            .unwrap_or_default();
        let stride = col_types.len();
        if stride == 0 {
            return Ok(());
        }
        let (off, len) = if tuple_idx >= 0 && (tuple_idx as usize) < stride {
            (tuple_idx as usize, 1)
        } else {
            (0, stride)
        };
        let row_vals = db_column_values(self.program, row_id, col);
        let start = (list_idx.max(0) as usize).saturating_mul(stride);
        for i in off..(off + len) {
            let val = row_vals
                .and_then(|v| v.get(start + i))
                .or_else(|| db_default_value(self.program, table_id, col, i));
            let ty = col_types.get(i).copied().unwrap_or(b'i');
            self.push_db_value(ty, val);
        }
        Ok(())
    }

    fn push_db_value(&mut self, ty: u8, val: Option<&ConfigValue>) {
        if ty == STRING_TYPE {
            let s = match val {
                Some(ConfigValue::Text(t)) => t.to_string(),
                _ => String::new(),
            };
            self.strings.push(s);
        } else {
            let v = match val {
                Some(ConfigValue::Int(n)) => *n,
                _ => -1,
            };
            self.push_int(v);
        }
    }

    fn cmd_db_getfieldcount(&mut self) -> Result<(), SimStop> {
        let [row_id, packed] = self.pop_ints::<2>()?;
        let table_id = (packed >> 12) & 0xffff;
        let col = ((packed >> 4) & 0x7f) as usize;
        let stride = self
            .program
            .packs
            .dbtables
            .get(&table_id)
            .and_then(|t| t.types.get(col))
            .map_or(1, Vec::len)
            .max(1);
        let count = self
            .program
            .packs
            .dbrows
            .get(&row_id)
            .and_then(|r| r.values.get(col))
            .map_or(0, |v| v.len() / stride);
        self.push_int(count as i32);
        Ok(())
    }
}

fn db_default_value(
    program: &crate::program::Program,
    table_id: i32,
    col: usize,
    i: usize,
) -> Option<&ConfigValue> {
    program
        .packs
        .dbtables
        .get(&table_id)
        .and_then(|t| t.defaults.get(col))
        .and_then(|d| d.get(i))
}

fn db_column_values(
    program: &crate::program::Program,
    row_id: i32,
    col: usize,
) -> Option<&Vec<ConfigValue>> {
    program
        .packs
        .dbrows
        .get(&row_id)
        .and_then(|r| r.values.get(col))
}

fn chunk_has_value(chunk: &[ConfigValue], check_off: usize, needle: &ConfigValue) -> bool {
    chunk.get(check_off).is_some_and(|v| v == needle)
}

fn row_matches_column(
    row: &crate::program::DbRow,
    col: usize,
    tuple_idx: i32,
    needle: &ConfigValue,
) -> bool {
    let Some(vals) = row.values.get(col) else {
        return false;
    };
    let stride = row.types.get(col).map_or(1, Vec::len).max(1);
    let check_off = if tuple_idx >= 0 {
        tuple_idx as usize
    } else {
        0
    };
    vals.chunks(stride)
        .any(|chunk| chunk_has_value(chunk, check_off, needle))
}
