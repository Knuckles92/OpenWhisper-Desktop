//! Real WebView2 IPC with a temporary profile, in-memory clipboard and fake save dialog.
//! Build ui, then use --features tauri/custom-protocol --test logs_windows -- --ignored.
#![cfg(windows)]
mod common;

use openwhisper_app_lib::{adapters::FakeFilePicker, ipc, log_review, logging};
use ow_platform::clipboard::ClipboardPort;
use std::{
    fs,
    sync::{Arc, mpsc},
    time::Duration,
};
use tauri::{Manager, WebviewWindow};

#[tauri::command]
fn result(tx: tauri::State<'_, mpsc::Sender<String>>, message: String) {
    let _ = tx.send(message);
}

fn probe(main: &WebviewWindow, rx: &mpsc::Receiver<String>, body: &str) {
    let js=r#"(() => {
        if (!window.__TAURI_INTERNALS__ || window.__probeRunning) return;
        window.__probeRunning = true;
        const invoke = window.__TAURI_INTERNALS__.invoke;
        const done = message => { window.__probeRunning = false; return invoke("result",{message}); };
        (async()=>{BODY})().then(()=>done("ok"),err=>done(String(err)));
    })()"#.replace("BODY",body);
    for _ in 0..30 {
        main.eval(&js).unwrap();
        if let Ok(message) = rx.recv_timeout(Duration::from_millis(500)) {
            assert_eq!(message, "ok");
            return;
        }
    }
    panic!("WebView2 did not finish the log review");
}

#[test]
#[ignore = "interactive"]
fn copy_cancel_and_save_use_the_same_checked_snapshot() {
    assert!(!tauri::is_dev());
    let mut context = tauri::generate_context!();
    let window = &mut context.config_mut().app.windows[0];
    window.visible = false;
    window.focus = false;
    let h = common::build_harness(vec![]);
    let log = logging::log_file(h.controller.paths());
    let out = log.with_file_name("checked.txt");
    fs::write(
        &log,
        "2026-12-22 07:00:00,123 - WARN - ow_audio - Saved recording: /home/dana/private.wav\r\n",
    )
    .unwrap();
    let picker = Arc::new(FakeFilePicker::default());
    let (tx, rx) = mpsc::channel::<String>();
    let app=tauri::Builder::default()
        .any_thread()
        .manage(Arc::new(h.controller.with_file_picker(picker.clone())))
        .manage(Arc::new(log_review::LogDialogs::default()))
        .manage(tx)
        .invoke_handler(tauri::generate_handler![
            result, ipc::read_logs,log_review::begin_log_review,
            log_review::update_log_review,log_review::finish_log_review
        ])
        .setup(move|app|{
            let main=app.get_webview_window("main").unwrap();
            let handle=app.handle().clone();
            std::thread::spawn(move||{
                let failed=std::panic::catch_unwind(std::panic::AssertUnwindSafe(||{
                    probe(&main,&rx,r#"
                        const filter={day:"latest",search:"",level:"warnings_only",days:[],crash:false};
                        const page=await invoke("read_logs",{filter});
                        if(page.matched!==1 || page.days[0].warnings!==1) throw Error("missing warning");
                        const p=await invoke("begin_log_review",{filter,includeCrash:false});
                        if(!p.text.includes("/home/[user]/[file]")) throw Error("unmasked log");
                        const next=await invoke("update_log_review",{id:p.id,options:{...p.options,words:["Saved"]}});
                        window.snapshot=next.id;
                        if(!next.text.includes("[hidden] recording")) throw Error("custom word");
                        const stale=await invoke("finish_log_review",{id:p.id,action:"copy"}).then(()=>true,()=>false);
                        if(stale) throw Error("stale copy accepted");
                        const cancel=await invoke("finish_log_review",{id:next.id,action:"save"});
                        if(cancel!=null) throw Error("cancel did not return null");
                    "#);
                    assert!(!out.exists());
                    fs::write(&log,"unseen\n").unwrap();
                    h.clipboard.fail_next_write("clipboard unavailable");
                    picker.set_paths(vec![log.clone()]);
                    probe(&main,&rx,r#"
                        const finish=action=>invoke("finish_log_review",{id:window.snapshot,action});
                        for(const action of ["copy","save"]){
                            if(await finish(action).then(()=>true,()=>false)) throw Error("expected failure: "+action);
                        }
                        await finish("copy");
                    "#);
                    assert_eq!(fs::read_to_string(&log).unwrap(),"unseen\n");
                    picker.set_paths(vec![out.clone()]);
                    probe(&main,&rx,r#"
                        const file=await invoke("finish_log_review",{id:window.snapshot,action:"save"});
                        if(file!=="checked.txt") throw Error("wrong filename");
                    "#);
                    let saved=fs::read_to_string(&out).unwrap();
                    assert!(saved.ends_with("[hidden] recording: /home/[user]/[file]\r\n"));
                    assert_eq!(Some(saved),h.clipboard.read_text().unwrap());
                })).is_err();
                handle.exit(i32::from(failed));
            });
            Ok(())
        }).build(context).unwrap();
    assert_eq!(app.run_return(|_, _| {}), 0);
}
