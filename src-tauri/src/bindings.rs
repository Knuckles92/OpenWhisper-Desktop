//! Writes `ui/src/lib/bindings.ts`: every command's name, arguments and result, from the Rust code.
//!
//! `ui/src/lib/ipc.ts` checks each call against it, so a renamed field or a missing argument fails
//! the UI's type check. Update the file after changing a command or a type it uses:
//!
//! ```text
//! npm run bindings
//! ```

use std::path::Path;

use specta_typescript::{Error, Typescript};
use tauri_specta::{Builder, ErrorHandlingMode, collect_commands};

/// Write the TypeScript for every registered command to `path`.
///
/// # Errors
/// A type that TypeScript cannot describe, or a file that cannot be written.
pub fn export(path: &Path) -> Result<(), Error> {
    Builder::<tauri::Wry>::new()
        .commands(with_commands!(collect_commands))
        // JSON has one number type, and the app's counts and sizes fit it exactly.
        .dangerously_cast_bigints_to_number()
        .error_handling(ErrorHandlingMode::Throw)
        .export(Typescript::default(), path)?;
    let generated = std::fs::read_to_string(path)?;
    std::fs::write(path, command_map(&generated))?;
    Ok(())
}

/// Keep the types and turn each generated function into one entry of a map.
///
/// `ipc.ts` has its own functions, with previews for a plain browser, so it needs the types of a
/// call and not another way to make it.
fn command_map(generated: &str) -> String {
    let mut map = String::from(
        "// Generated from the Rust commands by `npm run bindings`. Do not edit.\n\n\
         import type { Channel } from \"@tauri-apps/api/core\";\n\n\
         export interface Commands {\n",
    );
    for line in generated.lines() {
        let Some((signature, call)) =
            line.split_once("options?: InvokeOptions) => __TAURI_INVOKE<")
        else {
            continue;
        };
        let (_, args) = signature.split_once(": (").expect("a function");
        let (result, rest) = call.split_once(">(\"").expect("a result type");
        // A command that only succeeds or fails.
        let result = if result == "null" { "void" } else { result };
        let (name, _) = rest.split_once('"').expect("a command name");
        map.push_str(&format!("  {name}: {{ args: {{"));
        // The generator calls its own parameter `_options` when a command has an `options`.
        for arg in top_level_parts(args.trim_end_matches('_')) {
            let (name, ty) = arg.split_once(": ").expect("an argument type");
            // Tauri reads a missing argument as `None`.
            let optional = if ty.ends_with("| null") { "?" } else { "" };
            map.push_str(&format!(" {name}{optional}: {ty};"));
        }
        map.push_str(&format!(" }}; result: {result} }};\n"));
    }
    let (_, types) = generated
        .split_once("/* Types */")
        .expect("a types section");
    let types = types
        .split_once("/* Tauri Specta runtime */")
        .map_or(types, |(types, _)| types);
    map.push_str("}\n\n");
    map.push_str(types.trim());
    map.push('\n');
    map
}

/// Split arguments at the commas between them, not those inside a type.
fn top_level_parts(args: &str) -> Vec<&str> {
    let (mut parts, mut depth, mut start) = (Vec::new(), 0i32, 0);
    for (at, ch) in args.char_indices() {
        match ch {
            '(' | '[' | '{' | '<' => depth += 1,
            ')' | ']' | '}' | '>' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(args[start..at].trim());
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(args[start..].trim());
    parts.retain(|part| !part.is_empty());
    parts
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    fn saved() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../ui/src/lib/bindings.ts")
    }

    #[test]
    fn the_ui_has_the_current_command_types() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("bindings.ts");
        super::export(&current).unwrap();
        let read = |path: &Path| {
            std::fs::read_to_string(path)
                .unwrap_or_default()
                .replace("\r\n", "\n")
        };
        assert!(
            read(&saved()) == read(&current),
            "A command or its types changed. Run `npm run bindings` and commit the result."
        );
    }

    #[test]
    #[ignore = "`npm run bindings` runs this to write the file"]
    fn write_the_ui_command_types() {
        super::export(&saved()).unwrap();
    }
}
