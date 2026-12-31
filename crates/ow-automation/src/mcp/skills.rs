//! The Agent Skill OpenWhisper hands to assistants: `skills/list`, `skills/get` and `skill://`
//! resources.

use std::io::{Cursor, Write};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const SKILLS_EXTENSION: &str = "io.modelcontextprotocol/skills";
const INDEX_URI: &str = "skill://index.json";
const SKILL_URI: &str = "skill://openwhisper/SKILL.md";
const TTL_MS: u64 = 5 * 60 * 1000;

/// `(path, contents)`, with `SKILL.md` first.
const FILES: [(&str, &str); 5] = [
    (
        "SKILL.md",
        include_str!("../../skills/openwhisper/SKILL.md"),
    ),
    (
        "references/meeting-intelligence.md",
        include_str!("../../skills/openwhisper/references/meeting-intelligence.md"),
    ),
    (
        "references/organizing-and-notes.md",
        include_str!("../../skills/openwhisper/references/organizing-and-notes.md"),
    ),
    (
        "references/tools.md",
        include_str!("../../skills/openwhisper/references/tools.md"),
    ),
    (
        "references/workflows.md",
        include_str!("../../skills/openwhisper/references/workflows.md"),
    ),
];

const DESCRIPTION: &str = "Work with RustyWhisper over MCP: search, organize and annotate saved \
     dictations, meetings and walkthroughs, follow live meetings, personalize speech recognition, \
     and control the app.";

fn uri(path: &str) -> String {
    format!("skill://openwhisper/{path}")
}

fn skill_entry() -> Value {
    let resources: Vec<Value> = FILES
        .iter()
        .map(|(path, body)| {
            json!({
                "uri": uri(path),
                "digest": format!("sha256:{:x}", Sha256::digest(body.as_bytes())),
                "size": body.len(),
            })
        })
        .collect();
    json!({
        "uri": SKILL_URI,
        "frontmatter": {
            "name": "openwhisper",
            "description": DESCRIPTION,
            "license": "MIT",
            "metadata": { "author": "RustyWhisper", "mcp_server": "openwhisper" },
        },
        "resources": resources,
    })
}

/// Reply to `skills/list`.
#[must_use]
pub fn list() -> Value {
    json!({
        "resultType": "complete",
        "skills": [skill_entry()],
        "ttlMs": TTL_MS,
        "cacheScope": "private",
    })
}

/// The authenticated REST download contains exactly the bytes listed over MCP.
pub(crate) fn http_catalog() -> Value {
    let mut skill = skill_entry();
    skill["slug"] = json!("openwhisper");
    skill["download_path"] = json!("/v1/skills/openwhisper.zip");
    json!({ "extension": SKILLS_EXTENSION, "skills": [skill] })
}

pub(crate) fn archive() -> zip::result::ZipResult<Vec<u8>> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o644)
        .last_modified_time(
            zip::DateTime::from_date_and_time(2026, 1, 1, 0, 0, 0).unwrap_or_default(),
        );
    for (path, body) in FILES {
        writer.start_file(format!("openwhisper/{path}"), options)?;
        writer.write_all(body.as_bytes())?;
    }
    Ok(writer.finish()?.into_inner())
}

/// Reply to `skills/get`.
pub fn get(wanted: &str) -> Result<Value, String> {
    if wanted.trim() != SKILL_URI {
        return Err("Unknown skill URI.".to_owned());
    }
    Ok(json!({
        "resultType": "complete",
        "skill": skill_entry(),
        "ttlMs": TTL_MS,
        "cacheScope": "private",
    }))
}

/// Reply to `resources/list`.
#[must_use]
pub fn resources() -> Value {
    let mut out = vec![json!({
        "uri": INDEX_URI,
        "name": "skills-index",
        "description": "Catalog of bundled RustyWhisper Agent Skills with SHA-256 digests.",
        "mimeType": "application/json",
    })];
    out.extend(FILES.iter().map(|(path, _)| {
        json!({
            "uri": uri(path),
            "name": format!("openwhisper/{path}"),
            "description": if *path == "SKILL.md" {
                DESCRIPTION.to_owned()
            } else {
                format!("Reference document for the openwhisper skill ({path}).")
            },
            "mimeType": "text/markdown",
        })
    }));
    json!({ "resources": out })
}

/// Reply to `resources/read`.
pub fn read(wanted: &str) -> Result<Value, String> {
    if wanted == INDEX_URI {
        let index = json!({ "extension": SKILLS_EXTENSION, "skills": [skill_entry()] });
        return Ok(json!({ "contents": [{
            "uri": INDEX_URI,
            "mimeType": "application/json",
            "text": index.to_string(),
        }]}));
    }
    let (_, body) = FILES
        .iter()
        .find(|(path, _)| uri(path) == wanted)
        .ok_or("Unknown resource.")?;
    Ok(json!({ "contents": [{ "uri": wanted, "mimeType": "text/markdown", "text": body }] }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_archive_matches_its_manifest_and_is_reproducible() {
        use std::io::Read;

        let bytes = archive().unwrap();
        assert_eq!(bytes, archive().unwrap());
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let catalog = http_catalog();
        let files = catalog["skills"][0]["resources"].as_array().unwrap();
        assert_eq!(zip.len(), files.len());
        for manifest in files {
            let path = manifest["uri"]
                .as_str()
                .unwrap()
                .strip_prefix("skill://")
                .unwrap();
            let mut file = zip.by_name(path).unwrap();
            let mut contents = Vec::new();
            file.read_to_end(&mut contents).unwrap();
            assert_eq!(contents.len(), manifest["size"].as_u64().unwrap() as usize);
            assert_eq!(
                format!("sha256:{:x}", Sha256::digest(contents)),
                manifest["digest"]
            );
        }
    }

    #[test]
    fn every_listed_resource_can_be_read() {
        for item in resources()["resources"].as_array().unwrap() {
            let found = read(item["uri"].as_str().unwrap()).unwrap();
            assert!(!found["contents"][0]["text"].as_str().unwrap().is_empty());
        }
        assert!(read("skill://openwhisper/../secret").is_err());
        assert!(get(SKILL_URI).is_ok());
    }

    #[test]
    fn the_skill_names_only_tools_that_exist() {
        let own = crate::mcp::tools::build_tool_definitions();
        // Tool names in the reference table are the first cell of each row.
        let (_, tools) = FILES[3];
        for line in tools.lines().filter(|l| l.starts_with("| `")) {
            let name = line[3..].split('`').next().unwrap();
            let known = crate::mcp::app_tools::find_app_tool(name).is_some()
                || own.iter().any(|t| t.name == name);
            assert!(known, "{name}");
        }
    }
}
