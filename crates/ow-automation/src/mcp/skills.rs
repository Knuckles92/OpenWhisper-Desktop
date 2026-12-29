//! The Agent Skill OpenWhisper hands to assistants: `skills/list`, `skills/get` and `skill://`
//! resources.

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

const DESCRIPTION: &str = "Work with OpenWhisper over MCP: search, organize and annotate saved \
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
            "metadata": { "author": "OpenWhisper", "mcp_server": "openwhisper" },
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
        "description": "Catalog of bundled OpenWhisper Agent Skills with SHA-256 digests.",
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
