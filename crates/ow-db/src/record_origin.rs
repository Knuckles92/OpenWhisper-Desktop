//! Scope reads at the SQL boundary, before counts, cursors and FTS limits.
//! Python databases can have a dedicated origin column. Compatibility imports
//! also preserve it in metadata_json. An empty origin denotes a local record.
use rusqlite::{Connection, types::Value};

use crate::{DbResult, OriginFilter};

impl OriginFilter<'_> {
    pub(crate) fn predicate(
        self,
        conn: &Connection,
        table: &'static str,
        alias: &'static str,
        params: &mut Vec<Value>,
    ) -> DbResult<Option<String>> {
        if self == Self::All {
            return Ok(None);
        }
        let has_origin: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name='origin_device_id')",
            [table],
            |row| row.get(0),
        )?;
        let metadata = format!(
            "CASE WHEN json_valid({alias}.metadata_json) THEN nullif(json_extract({alias}.metadata_json, '$.origin_device_id'), '') END"
        );
        let origin = if has_origin {
            format!("coalesce(nullif({alias}.origin_device_id, ''), {metadata})")
        } else {
            metadata
        };
        Ok(Some(match self {
            Self::LocalOnly => format!("({origin}) IS NULL"),
            Self::Origin(device) => {
                params.push(Value::Text(device.to_owned()));
                format!("({origin}) = ?")
            }
            Self::All => unreachable!(),
        }))
    }
}
