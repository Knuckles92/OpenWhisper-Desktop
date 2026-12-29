//! A fresh address space per model keeps the process-global GGML backends
//! from binding to another runtime's DLLs. Only the two inherited pipes
//! carry model paths, audio and results. No local listener or temporary WAV.
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::backend::{DecoderLaunchParams, LocalDecoder, default_nemo_factory};
use crate::native_preview::StreamUpdate;
use crate::{EngineError, Transcript};

const FLAG: &str = "--openwhisper-native-worker";
const MAX_FRAME: usize = 32 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
enum Request {
    Load(DecoderLaunchParams),
    Decode(Option<String>),
    Stream {
        id: u64,
        language: Option<String>,
        begin: bool,
        finish: bool,
    },
    Reset(u64),
    Clean(bool),
}

fn frame(writer: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Speech message too large",
        ));
    }
    writer.write_all(&(bytes.len() as u32).to_le_bytes())?;
    writer.write_all(bytes)
}

fn read_frame(reader: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut len = [0; 4];
    reader.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid speech message size",
        ));
    }
    let mut bytes = vec![0; len];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn read_audio(reader: &mut impl Read) -> io::Result<Vec<f32>> {
    let bytes = read_frame(reader)?;
    if !bytes.len().is_multiple_of(4) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Truncated speech sample",
        ));
    }
    Ok(bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect())
}

fn reply<T: Serialize>(out: &mut impl Write, result: Result<T, EngineError>) -> io::Result<()> {
    let result = result.map_err(|err| match err {
        EngineError::Io(_) => EngineError::Inference(err.to_string()),
        other => other,
    });
    frame(out, &serde_json::to_vec(&result)?)?;
    out.flush()
}

fn serve(mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    let Request::Load(params) = serde_json::from_slice(&read_frame(&mut input)?)? else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Expected a speech model",
        ));
    };
    let mut decoder = match default_nemo_factory()(&params) {
        Ok(decoder) => decoder,
        Err(err) => return reply::<()>(&mut output, Err(err)),
    };
    reply(
        &mut output,
        Ok((decoder.runtime_version(), decoder.independent_streams())),
    )?;
    loop {
        let bytes = match read_frame(&mut input) {
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            result => result?,
        };
        match serde_json::from_slice(&bytes)? {
            Request::Load(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Model already loaded",
                ));
            }
            Request::Decode(language) => {
                let pcm = read_audio(&mut input)?;
                reply(&mut output, decoder.transcribe(&pcm, language.as_deref()))?;
            }
            Request::Stream {
                id,
                language,
                begin,
                finish,
            } => {
                let pcm = read_audio(&mut input)?;
                reply(
                    &mut output,
                    decoder.stream(id, language.as_deref(), &pcm, begin, finish),
                )?;
            }
            Request::Reset(id) => {
                decoder.reset_stream(id);
                reply(&mut output, Ok(()))?;
            }
            Request::Clean(clean) => reply(&mut output, decoder.set_clean_transcript(clean))?,
        }
    }
}

/// Call before GUI, profile, logging or single-instance initialization.
pub fn run_if_requested() {
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new(FLAG)) {
        return;
    }
    let worker = std::thread::Builder::new()
        .name("ow-speech".into())
        .spawn(|| serve(io::stdin().lock(), io::stdout().lock()));
    if !matches!(worker.map(|thread| thread.join()), Ok(Ok(Ok(())))) {
        std::process::exit(1);
    }
    std::process::exit(0);
}

struct Worker {
    child: Child,
    input: Option<ChildStdin>,
    output: ChildStdout,
    version: String,
    independent: bool,
}

impl Drop for Worker {
    fn drop(&mut self) {
        // EOF requests normal recognizer destruction on its owning thread.
        drop(self.input.take());
        let _ = self.child.wait();
    }
}

pub(crate) fn launch(
    exe: &Path,
    params: &DecoderLaunchParams,
) -> Result<Box<dyn LocalDecoder>, EngineError> {
    let mut command = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command
        .arg(FLAG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut worker = Worker {
        input: child.stdin.take(),
        output: child.stdout.take().expect("piped speech output"),
        child,
        version: String::new(),
        independent: false,
    };
    (worker.version, worker.independent) = worker.call(Request::Load(params.clone()), None)?;
    Ok(Box::new(worker))
}

impl Worker {
    fn call<T: DeserializeOwned>(
        &mut self,
        request: Request,
        audio: Option<&[f32]>,
    ) -> Result<T, EngineError> {
        let input = self.input.as_mut().ok_or(EngineError::WorkerDisconnected)?;
        let message = serde_json::to_vec(&request).map_err(io::Error::from)?;
        if audio.is_some_and(|pcm| pcm.len() > MAX_FRAME / 4) {
            return Err(EngineError::InvalidInput("Speech batch too large".into()));
        }
        frame(input, &message)?;
        if let Some(pcm) = audio {
            let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
            frame(input, &bytes)?;
        }
        input.flush()?;
        let bytes = read_frame(&mut self.output).map_err(|_| EngineError::WorkerDisconnected)?;
        serde_json::from_slice(&bytes).map_err(io::Error::from)?
    }
}

impl LocalDecoder for Worker {
    fn runtime_version(&self) -> String {
        self.version.clone()
    }
    fn independent_streams(&self) -> bool {
        self.independent
    }
    fn set_clean_transcript(&mut self, clean: bool) -> Result<(), EngineError> {
        self.call(Request::Clean(clean), None)
    }
    fn transcribe(
        &mut self,
        pcm: &[f32],
        language: Option<&str>,
    ) -> Result<Transcript, EngineError> {
        self.call(Request::Decode(language.map(str::to_owned)), Some(pcm))
    }
    fn stream(
        &mut self,
        id: u64,
        language: Option<&str>,
        pcm: &[f32],
        begin: bool,
        finish: bool,
    ) -> Result<StreamUpdate, EngineError> {
        self.call(
            Request::Stream {
                id,
                language: language.map(str::to_owned),
                begin,
                finish,
            },
            Some(pcm),
        )
    }
    fn reset_stream(&mut self, id: u64) {
        let _ = self.call::<()>(Request::Reset(id), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_is_lossless_and_frames_are_bounded() {
        let samples = [0.0f32, -0.3, 0.85, f32::MIN_POSITIVE];
        let bytes: Vec<_> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut data = Vec::new();
        frame(&mut data, &bytes).unwrap();
        assert_eq!(read_audio(&mut data.as_slice()).unwrap(), samples);
        assert!(read_audio(&mut &data[..data.len() - 1]).is_err());
        assert!(read_audio(&mut &[1, 0, 0, 0, 0][..]).is_err());
        assert!(read_frame(&mut &u32::MAX.to_le_bytes()[..]).is_err());
    }

    #[test]
    fn drops_cannot_be_misread_as_cancellation() {
        let mut bytes = Vec::new();
        reply::<()>(&mut bytes, Err(EngineError::Canceled)).unwrap();
        let response: Result<(), EngineError> =
            serde_json::from_slice(&read_frame(&mut bytes.as_slice()).unwrap()).unwrap();
        assert!(matches!(response, Err(EngineError::Canceled)));
        assert!(read_frame(&mut &[][..]).is_err());
    }
}
