use anyhow::Result;
use chrono::{Duration, Utc};
use news_api::{run, save_json, Options, Sources};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

#[test]
fn refresh_keeps_recent_history_and_retains_feeds_during_outages() -> Result<()> {
    let root = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}/feed", listener.local_addr()?);
    let now = Utc::now();
    let previous = json!({"articles":[
        {"url":"https://example.com/recent","publishedAt":(now-Duration::days(1)).to_rfc3339()},
        {"url":"https://example.com/expired","publishedAt":(now-Duration::days(8)).to_rfc3339()}
    ]});
    for name in ["headlines", "everything"] {
        save_json(
            &previous,
            &root.path().join(format!("data/in/general_{name}.json")),
            false,
        )?;
    }
    let document = format!(
        "<rss><channel><item><title>New story</title><link>https://example.com/new</link>\
         <pubDate>{}</pubDate></item></channel></rss>",
        now.to_rfc2822()
    );
    let server = std::thread::spawn(move || -> std::io::Result<()> {
        let (mut stream, _) = listener.accept()?;
        stream.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
        let mut reader = BufReader::new(&mut stream);
        let mut request = String::new();
        loop {
            assert_ne!(reader.read_line(&mut request)?, 0);
            if request.ends_with("\r\n\r\n") {
                break;
            }
        }
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/rss+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            document.len(),
            document
        )
    });
    let sources = Sources {
        countries: vec!["in".into()],
        categories: vec!["general".into()],
        rss_feeds: BTreeMap::from([(
            "in".into(),
            BTreeMap::from([("general".into(), vec![("Test Publisher".into(), url)])]),
        )]),
        ctv_health_url: String::new(),
    };
    let options = Options {
        root: root.path().to_owned(),
        dry_run: false,
        workers: 4,
    };
    assert_eq!(run(&options, &sources)?, 0);
    server.join().expect("Test publisher panicked")?;

    let mut snapshots = Vec::new();
    for name in [
        "in/general.json",
        "in/all.json",
        "data/in/general_headlines.json",
        "data/in/all_headlines.json",
        "data/in/general_everything.json",
    ] {
        let bytes = fs::read(root.path().join(name))?;
        let data: Value = serde_json::from_slice(&bytes)?;
        let urls: Vec<_> = data["articles"]
            .as_array()
            .expect("Feed articles")
            .iter()
            .map(|article| article["url"].as_str().expect("Article URL"))
            .collect();
        assert_eq!(
            urls,
            ["https://example.com/new", "https://example.com/recent"],
            "{name}"
        );
        snapshots.push((name, bytes));
    }
    let status_path = root.path().join("data/status.json");
    let status: Value = serde_json::from_slice(&fs::read(&status_path)?)?;
    assert_eq!(status["status"], "ok");
    assert_eq!(status["rss_feeds_succeeded"], 1);
    assert_eq!(status["feeds_updated"], 2);

    assert_eq!(run(&options, &sources)?, 1);
    for (name, bytes) in snapshots {
        assert_eq!(fs::read(root.path().join(name))?, bytes, "{name}");
    }
    let retained: Value = serde_json::from_slice(&fs::read(status_path)?)?;
    assert_eq!(retained["status"], "partial");
    assert_eq!(retained["rss_feeds_failed"], 1);
    assert_eq!(retained["feeds_updated"], 0);
    assert_eq!(retained["feeds_retained"], 2);
    assert_eq!(
        retained["feeds"][0]["last_successful_refresh"],
        status["feeds"][0]["last_successful_refresh"]
    );
    Ok(())
}
