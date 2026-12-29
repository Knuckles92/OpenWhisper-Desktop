//! Resumable Python-compatible records_begin, records_put and records_commit.
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::records::{
    MAX_MANIFEST_BYTES, MAX_RECORD_BYTES, MAX_RECORD_FILES, ManualRecordPayload,
    RECORD_MANIFEST_FILE, regular_file, sha256_bytes, sha256_file,
};
use crate::wire::RECORD_CHUNK_BYTES;
use crate::{RemoteConnection, RemoteError};

enum Source<'a> {
    Memory(&'a [u8]),
    File(&'a Path),
}

struct Part<'a> {
    name: &'a str,
    size: u64,
    source: Source<'a>,
}

impl<'a> Part<'a> {
    fn memory(name: &'a str, data: &'a [u8]) -> Self {
        Self {
            name,
            size: data.len() as u64,
            source: Source::Memory(data),
        }
    }

    async fn send(
        &self,
        conn: &RemoteConnection,
        record: &ManualRecordPayload,
        mut offset: u64,
    ) -> Result<(), RemoteError> {
        let name = self.name;
        let size = self.size;
        let (hash, mut file) = match self.source {
            Source::Memory(bytes) => (sha256_bytes(bytes), None),
            Source::File(path) => {
                let path_buf = path.to_owned();
                let hash = tokio::task::spawn_blocking(move || sha256_file(&path_buf))
                    .await
                    .map_err(|e| RemoteError::Io(std::io::Error::other(e)))??;
                (hash, Some(tokio::fs::File::open(path).await?))
            }
        };
        let mut buffer = Vec::new();
        let mut redirects = 0;
        loop {
            if offset > size {
                return Err(RemoteError::Protocol(format!(
                    "Invalid resume offset for {name}."
                )));
            }
            let len = (size - offset).min(RECORD_CHUNK_BYTES as u64) as usize;
            let chunk = match self.source {
                Source::Memory(data) => &data[offset as usize..offset as usize + len],
                Source::File(_) => {
                    let file = file.as_mut().expect("file source");
                    file.seek(std::io::SeekFrom::Start(offset)).await?;
                    buffer.resize(len, 0);
                    file.read_exact(&mut buffer).await?;
                    buffer.as_slice()
                }
            };
            let reply = conn
                .request(
                    "records_put",
                    json!({"kind":record.kind,"record_id":record.record_id,"name":name,"size":size,
                    "sha256":hash,"offset":offset}),
                    chunk,
                    Some(Duration::from_secs(120)),
                )
                .await?;
            let next = reply["received"].as_u64().ok_or_else(|| {
                RemoteError::Protocol(format!("The host did not acknowledge {name}."))
            })?;
            if reply["done"] == true && next == size {
                return Ok(());
            }
            if next != offset + len as u64 || next == offset {
                redirects += 1;
                if redirects > 2 || reply["resume"] != true {
                    return Err(RemoteError::Protocol(format!(
                        "The host could not resume {name}."
                    )));
                }
            }
            offset = next;
        }
    }
}

async fn send(
    conn: &RemoteConnection,
    record: &ManualRecordPayload,
    parts: &[Part<'_>],
    bytes: u64,
) -> Result<(), RemoteError> {
    let begin = conn.request("records_begin",
        json!({"kind":record.kind,"record_id":record.record_id,"files":parts.len(),"bytes":bytes}),
        &[],Some(Duration::from_secs(60))).await?;
    for part in parts {
        // Even completed files get a zero-length confirmation with the current
        // digest so an interrupted upload cannot reuse an older same-size file.
        let offset = begin["received"][part.name]
            .as_u64()
            .unwrap_or(0)
            .min(part.size);
        part.send(conn, record, offset).await?;
    }
    Ok(())
}

pub(crate) async fn upload(
    conn: &RemoteConnection,
    record: &ManualRecordPayload,
) -> Result<Value, RemoteError> {
    let caps = &conn.ready()["capabilities"];
    if record.kind == "walkthrough" && caps["walkthrough_records"] != true {
        return Err(RemoteError::InvalidInput("The paired computer does not accept Walkthroughs. Check its version and record sharing settings.".into()));
    }
    let manifest = serde_json::to_vec(&record.manifest)?;
    let mut parts = Vec::new();
    for (name, bytes) in &record.attachments {
        parts.push(Part::memory(name, bytes));
    }
    for (name, path) in &record.paths {
        if !regular_file(path) {
            return Err(RemoteError::InvalidInput(format!(
                "{name} is no longer available."
            )));
        }
        let size = path.metadata()?.len();
        if let Some(expected) = record.manifest["files"][name].as_u64()
            && expected != size
        {
            return Err(RemoteError::InvalidInput(format!(
                "{name} changed before transfer."
            )));
        }
        parts.push(Part {
            name,
            size,
            source: Source::File(path),
        });
    }
    parts.push(Part::memory(RECORD_MANIFEST_FILE, &manifest));
    let bytes = parts.iter().fold(0u64, |n, p| n.saturating_add(p.size));
    if manifest.len() as u64 > MAX_MANIFEST_BYTES
        || parts.len() as u64 > MAX_RECORD_FILES
        || bytes > MAX_RECORD_BYTES
    {
        return Err(RemoteError::InvalidInput(
            "The record is too large to transfer.".into(),
        ));
    }
    let identity = json!({"kind":record.kind,"record_id":record.record_id});
    match send(conn, record, &parts, bytes).await {
        Err(RemoteError::Request {
            code: Some(code), ..
        }) if code == "bad_request" => {
            // A different selection may have left incompatible staging data.
            conn.request(
                "records_abort",
                identity.clone(),
                &[],
                Some(Duration::from_secs(30)),
            )
            .await?;
            send(conn, record, &parts, bytes).await?;
        }
        result => result?,
    }
    let result = conn
        .request(
            "records_commit",
            identity,
            &[],
            Some(Duration::from_secs(300)),
        )
        .await?;
    if result["stored"] != true {
        return Err(RemoteError::Protocol(
            "The host did not confirm it saved this record.".into(),
        ));
    }
    Ok(result)
}
