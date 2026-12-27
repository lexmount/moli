use moli_core::runtime::{Browser, BrowserConfig};
use moli_test_support::FixtureServer;
use serde_json::{Value, json};
use tokio::time::Duration;

async fn evaluate(script: &str) -> Value {
    let server = FixtureServer::spawn().await.unwrap();
    let browser = Browser::new(BrowserConfig::default()).unwrap();
    let mut page = browser.fetch(&server.url("/static")).await.unwrap();
    let script = format!("{script}.then(value => JSON.stringify(value))");
    let result = tokio::time::timeout(
        Duration::from_secs(15),
        page.evaluate_runtime_expression_with_await_async(&script, true),
    )
    .await
    .expect("history promises should settle")
    .expect("history probe");
    server.shutdown().await;
    assert!(result["exceptionDetails"].is_null(), "{result}");
    serde_json::from_str(result["value"].as_str().expect("history result as JSON")).unwrap()
}

const REPEATED_PROBE: &str = r#"(async () => {
 const method=METHOD, child=CHILD;
 let frame,win=window;
 if(child) {
   frame=document.createElement('iframe');frame.src='static?repeated';
   const loaded=new Promise(resolve=>frame.onload=resolve);
   document.body.append(frame);await loaded;
   await new Promise(resolve=>setTimeout(resolve,0));
   win=frame.contentWindow;
 }
 const nav=win.navigation,firstKey=nav.currentEntry.key;
 await nav.navigate('#one').finished;
 await nav.navigate('#two').finished;
 if(method==='forward')await nav.traverseTo(firstKey).finished;
 const index=nav.currentEntry.index;
 const destination=nav.entries()[method==='forward'?index+1:method==='back'?index-1:0];
 const events=[];
 nav.addEventListener('navigate',event=>events.push({
   type:event.navigationType,key:event.destination.key===destination.key
 }));
 const begin=()=>method==='traverseTo'?nav.traverseTo(firstKey):nav[method]();
 const a=begin(),b=begin();
 const queuedIndex=nav.currentEntry.index;
 const outcomes=await Promise.all([a.committed,a.finished,b.committed,b.finished].map(p=>
   p.then(entry=>entry.key===destination.key,error=>error.name)));
 const result={outcomes,events,
   sharedCommitted:a.committed===b.committed,
   sharedFinished:a.finished===b.finished,
   unchangedWhileQueued:queuedIndex===index,
   destination:nav.currentEntry.key===destination.key
 };
 if(frame)frame.remove();
 return result;
})()"#;

#[tokio::test(flavor = "multi_thread")]
async fn queued_navigation_api_calls_reuse_the_committed_entry_destination() {
    for child in [false, true] {
        for method in ["back", "forward", "traverseTo"] {
            let result = evaluate(
                &REPEATED_PROBE
                    .replace("METHOD", &json!(method).to_string())
                    .replace("CHILD", &child.to_string()),
            )
            .await;
            assert_eq!(
                result,
                json!({
                    "outcomes":[true,true,true,true],
                    "events":[{"type":"traverse", "key":true}],
                    "sharedCommitted":true,
                    "sharedFinished":true,
                    "unchangedWhileQueued":true,
                    "destination":true,
                }),
                "{child}/{method}: {result}"
            );
        }
    }
}
