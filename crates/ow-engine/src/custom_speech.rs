//! Inspect local model files without loading a native library. GGUF metadata
//! is untrusted, so cap strings, collection lengths and total work.
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek};
use std::path::Path;

use ow_core::{catalog::SPEECH_MODELS, custom_speech::CustomSpeechModel};
use serde::Serialize;
use sha2::{Digest, Sha256};

pub mod discovery;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ModelInspection {
    pub path: String,
    pub label: String,
    pub architecture: String,
    pub backend: Option<String>,
    pub size_bytes: u64,
    pub builtin: Option<String>,
}

fn read<const N: usize>(reader: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid or unsupported GGUF metadata",
    )
}

fn string(reader: &mut impl Read, limit: u64) -> io::Result<String> {
    let len = u64::from_le_bytes(read(reader)?);
    if len > limit {
        return Err(invalid());
    }
    let mut bytes = vec![0; len as usize];
    reader.read_exact(&mut bytes)?;
    String::from_utf8(bytes).map_err(|_| invalid())
}

fn metadata(file: &mut File, size: u64) -> io::Result<BTreeMap<String, String>> {
    let mut stream = BufReader::new(file);
    if &read::<4>(&mut stream)? != b"GGUF"
        || !matches!(u32::from_le_bytes(read(&mut stream)?), 2 | 3)
    {
        return Err(invalid());
    }
    let _tensors = u64::from_le_bytes(read(&mut stream)?);
    let count = u64::from_le_bytes(read(&mut stream)?);
    let mut values = BTreeMap::new();
    let mut strings_left = 100_000u64;
    for _ in 0..count.min(512) {
        let key = string(&mut stream, 1024)?;
        let kind = u32::from_le_bytes(read(&mut stream)?);
        let (kind, n) = if kind == 9 {
            (
                u32::from_le_bytes(read(&mut stream)?),
                u64::from_le_bytes(read(&mut stream)?),
            )
        } else {
            (kind, 1)
        };
        let value = if kind == 8 && n == 1 {
            string(&mut stream, 4096)?
        } else if kind == 7 && n == 1 {
            (read::<1>(&mut stream)?[0] != 0).to_string()
        } else {
            match kind {
                8 => {
                    strings_left = strings_left.checked_sub(n).ok_or_else(invalid)?;
                    for _ in 0..n {
                        let len = i64::from_le_bytes(read(&mut stream)?);
                        if len < 0 || len as u64 > size {
                            return Err(invalid());
                        }
                        stream.seek_relative(len)?;
                    }
                }
                _ => {
                    let width = match kind {
                        0 | 1 | 7 => 1,
                        2 | 3 => 2,
                        4..=6 => 4,
                        10..=12 => 8,
                        _ => return Err(invalid()),
                    };
                    let bytes = n
                        .checked_mul(width)
                        .filter(|&bytes| bytes <= size)
                        .ok_or_else(invalid)?;
                    stream.seek_relative(bytes as i64)?;
                }
            }
            String::new()
        };
        if stream.stream_position()? > size {
            return Err(invalid());
        }
        values.insert(key, value);
    }
    Ok(values)
}

fn family(
    meta: &BTreeMap<String, String>,
    arch: &str,
    label: &str,
) -> Result<Option<String>, String> {
    let prefix = |name: &str| meta.keys().any(|key| key.starts_with(name));
    let family = meta
        .get("transcribe.family")
        .map(|s| s.to_lowercase())
        .unwrap_or_default();
    let backend = if arch.contains("whisper") || family.contains("whisper") || prefix("whisper.") {
        "local_whisper"
    } else if arch.contains("moonshine") || family.contains("moonshine") || prefix("moonshine.") {
        "moonshine"
    } else if arch.starts_with("qwen") && (arch.contains("asr") || prefix("stt."))
        || prefix("qwen3_asr.")
        || prefix("qwen_asr.")
        || family.contains("qwen")
    {
        "qwen_asr"
    } else if arch == "cohere_v2"
        || (arch.starts_with("cohere") && prefix("stt."))
        || family.contains("cohere")
    {
        "cohere_transcribe"
    } else if arch.starts_with("nemotron")
        || prefix("nemotron.")
        || meta.contains_key("asr.att_context_style")
    {
        "nemotron"
    } else if arch == "asr" || prefix("asr.") || prefix("nemo.") {
        if label.to_lowercase().contains("nemotron")
            || meta.get("asr.streaming").is_some_and(|s| s == "true")
        {
            "nemotron"
        } else {
            "parakeet"
        }
    } else if arch.starts_with("parakeet") || prefix("parakeet.") || family.contains("parakeet") {
        "parakeet_unified"
    } else if matches!(
        arch,
        "llama"
            | "mistral"
            | "mixtral"
            | "gemma"
            | "gemma2"
            | "gemma3"
            | "phi2"
            | "phi3"
            | "deepseek"
            | "deepseek2"
            | "deepseek3"
            | "falcon"
            | "mpt"
            | "gpt2"
            | "gptneox"
            | "bloom"
            | "starcoder"
            | "starcoder2"
            | "command-r"
            | "cohere2"
            | "internlm2"
            | "olmo"
            | "olmo2"
            | "baichuan"
            | "chatglm"
            | "bert"
            | "nomic-bert"
            | "jina-bert"
            | "clip"
            | "qwen2"
            | "qwen2moe"
            | "qwen3moe"
            | "smollm"
            | "granite"
            | "rwkv"
            | "mamba"
            | "jamba"
            | "exaone"
            | "minicpm"
            | "llava"
            | "qwen2vl"
            | "qwen25vl"
            | "pixtral"
            | "siglip"
            | "t5"
            | "t5encoder"
    ) || (arch == "qwen3" && prefix("qwen3."))
    {
        return Err(format!(
            "The file contains a {arch} model. Choose a speech model."
        ));
    } else {
        return Ok(None);
    };
    Ok(Some(backend.into()))
}

/// Hash only when an explicit inspection finds a matching published file size.
pub fn inspect(path: &Path, verify_builtin: bool) -> Result<ModelInspection, String> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"))
        || !path.is_file()
    {
        return Err("Choose an existing .gguf file.".into());
    }
    // Hugging Face snapshots link a named file to an extensionless blob.
    // Keep the filename in the saved path so later inspections can reopen it.
    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    let mut file = File::open(&path).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    let meta = metadata(&mut file, size).map_err(|e| format!("Cannot read GGUF header. {e}"))?;
    let architecture = meta
        .get("general.architecture")
        .map(|s| s.to_lowercase())
        .unwrap_or_default();
    let label = meta
        .get("general.name")
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| {
            path.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        });
    let backend = family(&meta, &architecture, &label)?;
    let mut builtin = None;
    let mut digest = None;
    if verify_builtin {
        for model in SPEECH_MODELS {
            for part in model
                .artifacts
                .iter()
                .filter(|p| p.name.ends_with(".gguf") && p.size_bytes == size)
            {
                if digest.is_none() {
                    file.rewind().map_err(|e| e.to_string())?;
                    let mut hash = Sha256::new();
                    let mut buffer = vec![0; 65536];
                    loop {
                        let len = file.read(&mut buffer).map_err(|e| e.to_string())?;
                        if len == 0 {
                            break;
                        }
                        hash.update(&buffer[..len]);
                    }
                    use std::fmt::Write;
                    let mut hex = String::with_capacity(64);
                    for byte in hash.finalize() {
                        let _ = write!(&mut hex, "{byte:02x}");
                    }
                    digest = Some(hex);
                }
                if digest.as_deref() == Some(part.sha256) {
                    builtin = Some(model.label.to_owned());
                }
            }
        }
    }
    Ok(ModelInspection {
        path: path.to_string_lossy().into_owned(),
        label,
        architecture,
        backend,
        size_bytes: size,
        builtin,
    })
}

pub fn prepare(mut model: CustomSpeechModel) -> Result<CustomSpeechModel, String> {
    let info = inspect(Path::new(&model.path), false)?;
    if model.base().is_none() {
        return Err("Select a supported engine and model size.".into());
    }
    if let Some(detected) = info.backend
        && detected != model.backend
    {
        return Err(format!(
            "This file is for {detected}. Choose the matching engine."
        ));
    }
    model.path = info.path;
    if model.label.trim().is_empty() {
        model.label = info.label;
    }
    Ok(model)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn invalid_headers_and_text_models_are_rejected_before_native_loading() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("sample.gguf");
        fs::write(&path, b"bad").unwrap();
        assert!(inspect(&path, false).is_err());
        let mut data = b"GGUF".to_vec();
        data.extend(3u32.to_le_bytes());
        data.extend(1u64.to_le_bytes());
        data.extend(1u64.to_le_bytes());
        let key = b"general.architecture";
        data.extend((key.len() as u64).to_le_bytes());
        data.extend(key);
        data.extend(8u32.to_le_bytes());
        for arch in ["llama", "qwen3-asr"] {
            let mut bytes = data.clone();
            bytes.extend((arch.len() as u64).to_le_bytes());
            bytes.extend(arch.as_bytes());
            fs::write(&path, bytes).unwrap();
            if arch == "llama" {
                assert!(inspect(&path, false).is_err());
            } else {
                assert_eq!(
                    inspect(&path, true).unwrap().backend.as_deref(),
                    Some("qwen_asr")
                );
                let wrong = CustomSpeechModel {
                    path: path.to_string_lossy().into_owned(),
                    backend: "moonshine".into(),
                    arch: "small".into(),
                    ..Default::default()
                };
                assert!(prepare(wrong).is_err());
            }
        }
        data.extend(u64::MAX.to_le_bytes());
        fs::write(&path, data).unwrap();
        assert!(inspect(&path, true).is_err());
    }
}
