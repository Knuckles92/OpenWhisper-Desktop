"""Write crates/ow-core/src/speech_models.rs from OpenWhisper's pinned model files.

Whisper and Moonshine come from their transcribe.cpp conversions on Hugging Face; everything else
from OpenWhisper's own lists. Run from the repository root:

    python tools/gen/local_speech_models.py D:/coding/whisper_local
"""
import json
import subprocess
import sys
import urllib.request

HUB = {}


def fetch(name):
    if name not in HUB:
        url = f'https://huggingface.co/api/models/handy-computer/{name}-gguf?blobs=true'
        HUB[name] = json.load(urllib.request.urlopen(url, timeout=60))
    return HUB[name]


L = sys.argv[1] + '/services/local_asr/'
mj=json.load(open(L+'models.json',encoding='utf-8-sig')); qj=json.load(open(L+'qwen_gguf_models.json',encoding='utf-8-sig'))
def pinned(spec): return spec['repo'],spec['revision'],[(f['name'],f['url'],f['sha256'],f['size_bytes']) for f in spec['files']]
def hub(r):
    d = fetch(r)
    repo = f'handy-computer/{r}-gguf'
    fs = [(s['rfilename'], f'https://huggingface.co/{repo}/resolve/{d["sha"]}/{s["rfilename"]}',
           s['lfs']['sha256'], s['size'])
          for s in d['siblings'] if s['rfilename'].endswith('Q8_0.gguf')]
    assert len(fs) == 1
    return repo, d['sha'], fs


M=[]
def add(key,backend,family,label,purpose,lic,summary,langs,src,stream=False,meet=True,final=False,warm=True,inc=True,prev=True,native=False,canon=''):
    M.append((key,backend,family,label,purpose,lic,summary,langs,stream,meet,final,warm,inc,prev,native,canon,src))
add('parakeet-v3','parakeet','parakeet','Parakeet TDT 0.6B v3','Fast dictation and files','CC-BY-4.0','25 European languages','EUROPEAN_LANGUAGES',pinned(mj['parakeet-v3']),canon='parakeet-tdt-0.6b-v3')
add('orukeet-v0.1','parakeet','parakeet','Orukeet TDT 0.6B','Community adaptation of Parakeet for multilingual transcription','CC-BY-SA-4.0','25 European languages, including Russian and English','EUROPEAN_LANGUAGES',pinned(mj['orukeet-v0.1']))
add('parakeet-unified-en','parakeet_unified','parakeet','Parakeet Unified EN 0.6B','English dictation and meetings with readable live text','NVIDIA Open Model License','English','ENGLISH_ONLY',pinned(mj['parakeet-unified-en']),stream=True,final=True,native=True)
add('parakeet-110m-en','parakeet_unified','parakeet','Parakeet TDT-CTC 110M','Compact English dictation and meetings','CC-BY-4.0','English','ENGLISH_ONLY',pinned(mj['parakeet-110m-en']))
add('nemotron-3.5','nemotron','nemotron','Nemotron 3.5 ASR 0.6B','Live speech recognition','OpenMDW-1.1','Multilingual; coverage varies by locale','PRESET_LANGUAGES',pinned(mj['nemotron-3.5']),stream=True,native=True)
add('cohere-transcribe-2.0-nano','cohere_transcribe','cohere','Cohere Transcribe 2 Nano','Fast multilingual dictation and meetings','Apache-2.0','14 languages','COHERE_LANGUAGES',pinned(mj['cohere-transcribe-2.0-nano']))
add('cohere-transcribe-2.0','cohere_transcribe','cohere','Cohere Transcribe 2','Accuracy-focused multilingual transcription','Apache-2.0','14 languages','COHERE_LANGUAGES',pinned(mj['cohere-transcribe-2.0']),prev=False)
add('qwen-0.6b','qwen_asr','qwen','Qwen3-ASR 0.6B','Efficient multilingual transcription','Apache-2.0','30 languages and 22 Chinese dialects','PRESET_LANGUAGES',pinned(qj['qwen-0.6b']),meet=False,warm=False,inc=False,prev=False)
add('qwen-1.7b','qwen_asr','qwen','Qwen3-ASR 1.7B','Accuracy-focused transcription','Apache-2.0','30 languages and 22 Chinese dialects','PRESET_LANGUAGES',pinned(qj['qwen-1.7b']),meet=False,warm=False,inc=False,prev=False)
add('fourier-2b','qwen_asr','qwen','Fourier 2B (English, noncommercial)',"Oruk's English fine-tune of Qwen3-ASR 1.7B",'CC-BY-NC-4.0','English','ENGLISH_ONLY',pinned(qj['fourier-2b']),meet=False,warm=False,inc=False,prev=False)
add('moonshine-small','moonshine','moonshine','Moonshine Streaming Small','Fast CPU transcription','MIT','English','ENGLISH_ONLY',hub('moonshine-streaming-small'))
add('moonshine-medium','moonshine','moonshine','Moonshine Streaming Medium','CPU transcription with a larger model','MIT','English','ENGLISH_ONLY',hub('moonshine-streaming-medium'))
for key,r,label,purpose in [('base','whisper-base','Whisper Base','Small multilingual model for any computer'),('base.en','whisper-base.en','Whisper Base (English)','Small English model for any computer'),('tiny','whisper-tiny','Whisper Tiny','Smallest multilingual model'),('tiny.en','whisper-tiny.en','Whisper Tiny (English)','Smallest English model'),('small','whisper-small','Whisper Small','Balanced multilingual transcription'),('small.en','whisper-small.en','Whisper Small (English)','Balanced English transcription'),('medium','whisper-medium','Whisper Medium','More accurate multilingual transcription'),('medium.en','whisper-medium.en','Whisper Medium (English)','More accurate English transcription'),('large-v1','whisper-large','Whisper Large v1','Original large multilingual model'),('large-v2','whisper-large-v2','Whisper Large v2','Large multilingual model'),('large-v3','whisper-large-v3','Whisper Large v3','Most accurate multilingual Whisper'),('turbo','whisper-large-v3-turbo','Whisper Large v3 Turbo','Near large-v3 accuracy at higher speed')]:
    en=key.endswith('.en')
    add(key,'local_whisper','whisper',label,purpose,'MIT' if key=='turbo' else 'Apache-2.0','English' if en else '99 languages','ENGLISH_ONLY' if en else 'WHISPER_LANGUAGES',hub(r),prev=key.split('.')[0] in('tiny','base','small','turbo'))
b=lambda v:'true' if v else 'false'
q=json.dumps
o='''//! Local speech models and their pinned downloads. Generated by
//! `tools/gen/local_speech_models.py`.

use crate::catalog::{ModelArtifact, SpeechModelDescriptor};

pub(crate) const EUROPEAN_LANGUAGES: &[&str] = &["en", "ru", "es", "fr", "pt", "auto"];
/// The short list offered for engines that cover many more languages than a field can hold.
pub(crate) const PRESET_LANGUAGES: &[&str] = &["en", "ru", "es", "fr", "pt", "zh", "auto"];
const COHERE_LANGUAGES: &[&str] = &[
    "en", "es", "fr", "de", "it", "pt", "nl", "pl", "ar", "zh", "ja", "ko", "vi", "el", "auto",
];
/// Every language the app names; Whisper knows them all.
const WHISPER_LANGUAGES: &[&str] = &[
    "en", "es", "fr", "de", "it", "pt", "nl", "pl", "ru", "uk", "tr", "ar", "he", "hi", "zh", "ja",
    "ko", "vi", "th", "id", "sv", "da", "no", "fi", "cs", "el", "ro", "hu", "auto",
];
const ENGLISH_ONLY: &[&str] = &["en"];

/// Built-in local speech models. The first of each backend is its default.
pub const SPEECH_MODELS: &[SpeechModelDescriptor] = &[
'''
for (key,backend,family,label,purpose,lic,summary,langs,stream,meet,final,warm,inc,prev,native,canon,(repo,rev,files)) in M:
    o+=f'''    SpeechModelDescriptor {{
        key: {q(key)},
        backend: {q(backend)},
        family: {q(family)},
        label: {q(label)},
        purpose: {q(purpose)},
        license: {q(lic)},
        languages_summary: {q(summary)},
        language_codes: {langs},
        streaming: {b(stream)},
        meeting_supported: {b(meet)},
        stream_final: {b(final)},
        warmup: {b(warm)},
        incremental: {b(inc)},
        preview: {b(prev)},
        native_stream_preview: {b(native)},
        canonical_id: {q(canon)},
        repo: {q(repo)},
        revision: {q(rev)},
        artifacts: &[
'''
    for n,u,h,s in files:
        o+=f'''            ModelArtifact {{
                name: {q(n)},
                url: {q(u)},
                sha256: {q(h)},
                size_bytes: {s},
            }},
'''
    o+='        ],\n    },\n'
o+='];\n'
open('crates/ow-core/src/speech_models.rs','w',encoding='utf8',newline='').write(o)
subprocess.run(['rustfmt', '--edition', '2024', 'crates/ow-core/src/speech_models.rs'], check=True)
print(len(M), 'models')
