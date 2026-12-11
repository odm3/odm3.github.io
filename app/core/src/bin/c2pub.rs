//! Headless runner for testing the publisher without the desktop app:
//!     c2pub <data dir>      (C2_URL, C2_API and C2_EVENT_CODE env vars are honoured on first run)
//! Prints status changes and log lines to stdout.

use std::path::PathBuf;
use std::time::Duration;

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "c2pub-data".into()));
    let sh = c2pub_core::start(dir, Box::new(|t, m| println!("NOTIFY {t}: {m}")));
    if let Ok(code) = std::env::var("C2_EVENT_CODE") {
        sh.set_event_override(&code);
    }
    let mut shown = 0;
    let mut last = String::new();
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let st = sh.status();
        for l in st.log.iter().skip(shown.min(st.log.len())) {
            println!("{l}");
        }
        shown = st.log.len();
        let line = format!("site={} code={} c2={} c2code={} event={} sched={} scored={} final={}",
            st.site, st.approval_code, st.c2, st.c2_code, st.event_code, st.schedule, st.scored, st.is_final);
        if line != last {
            println!("STATUS {line}");
            last = line;
        }
    }
}
