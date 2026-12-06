//! Resumable engine on the system libcurl: one thread per transfer, `Range` + `If-Range` with a
//! strong ETag. It never follows redirects: the caller does, so each hop gets its own cookies.

use crate::i18n::{tr, trf};
use curl::easy::{Easy2, Handler, List, WriteError};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// A transfer below one byte per second for this long is dead.
const STALL_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Job {
    pub url: String,
    /// Extra headers (`Name: value`), e.g. cookies for this very URL.
    pub headers: Vec<String>,
    pub user_agent: String,
    /// Empty for a direct connection (environment variables are ignored).
    pub proxy: String,
    /// Partial file; its length is where the transfer continues.
    pub partial: PathBuf,
    /// Strong validator and size of the file being downloaded.
    pub etag: String,
    pub total: u64,
    /// First request of a hand-over: anything but the very same file is rejected.
    pub probe: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Complete,
    /// Stopped on request; the partial file stays.
    Stopped,
    Redirect(String),
    /// The partial file stays: it may be resumed later.
    Failed(String),
}

/// Shared between the transfer thread and its owner.
#[derive(Default)]
pub struct Progress {
    /// Bytes in the partial file.
    pub received: AtomicU64,
    /// Bytes that were already there when this transfer began.
    pub base: AtomicU64,
    /// The response was the expected one and the body is being written.
    pub accepted: AtomicBool,
    stop: AtomicBool,
    outcome: Mutex<Option<Outcome>>,
    /// Set when the server sent a different file and the download started over.
    restarted: Mutex<Option<(Option<String>, u64)>>,
}

impl Progress {
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// `Some` once the transfer ended.
    pub fn outcome(&self) -> Option<Outcome> {
        self.outcome.lock().unwrap().clone()
    }

    /// New validator (if any) and size, once, after a restart from zero.
    pub fn take_restart(&self) -> Option<(Option<String>, u64)> {
        self.restarted.lock().unwrap().take()
    }

    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// An entity tag usable to resume: weak ones (`W/`) only promise equivalent content.
pub fn strong_etag(value: &str) -> Option<&str> {
    let value = value.trim();
    (value.len() > 2 && value.starts_with('"') && value.ends_with('"')).then_some(value)
}

/// What to do with a response, decided before writing anything.
#[derive(Debug, PartialEq)]
enum Reply {
    Append,
    /// The file changed (or ranges are ignored): write it again from the start.
    Restart,
    /// Nothing left to ask for.
    Complete,
    Redirect,
    Reject(String),
}

/// `bytes 10-19/20` → (10, 20).
fn content_range(value: &str) -> Option<(u64, u64)> {
    let (range, total) = value.trim().strip_prefix("bytes ")?.split_once('/')?;
    let (start, _) = range.split_once('-')?;
    Some((start.parse().ok()?, total.parse().ok()?))
}

fn judge(job: &Job, offset: u64, status: u32, headers: &HashMap<String, String>) -> Reply {
    let header = |name: &str| headers.get(name).map(String::as_str);
    let encoded = header("content-encoding").is_some_and(|e| !e.eq_ignore_ascii_case("identity"));
    let etag = header("etag");
    let length = header("content-length").and_then(|v| v.parse::<u64>().ok());
    match status {
        300..=399 if !job.probe => Reply::Redirect,
        _ if encoded => Reply::Reject(tr("the server compressed the response")),
        206 if offset > 0 => match header("content-range").and_then(content_range) {
            Some((start, total)) if start == offset && total == job.total && etag.is_none_or(|e| e.trim() == job.etag) => {
                Reply::Append
            }
            _ => Reply::Reject(tr("the server returned a fragment that does not match")),
        },
        200 => {
            let same = etag.map(str::trim) == Some(job.etag.as_str()) && length == Some(job.total);
            if offset == 0 && same {
                Reply::Append
            } else if job.probe {
                Reply::Reject(tr("the response is not the same"))
            } else {
                Reply::Restart
            }
        }
        416 if offset == job.total => Reply::Complete,
        _ => Reply::Reject(trf("the server answered {status}", &[("status", &status.to_string())])),
    }
}

struct Transfer {
    job: Job,
    offset: u64,
    status: u32,
    headers: HashMap<String, String>,
    reply: Option<Reply>,
    file: Option<File>,
    io_error: Option<String>,
    progress: Arc<Progress>,
}

impl Transfer {
    /// Judges the response and opens the partial file if the body is wanted.
    fn open(&mut self) {
        let mut reply = judge(&self.job, self.offset, self.status, &self.headers);
        let restart = reply == Reply::Restart;
        if matches!(reply, Reply::Append | Reply::Restart) && !self.progress.stopping() {
            let mut options = OpenOptions::new();
            options.create(true);
            if restart || self.offset == 0 {
                options.write(true).truncate(true);
            } else {
                options.append(true);
            }
            match options.open(&self.job.partial) {
                Ok(file) => {
                    if restart {
                        let etag = self.headers.get("etag").and_then(|e| strong_etag(e)).map(String::from);
                        let total = self.headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
                        self.job.total = total;
                        self.offset = 0;
                        self.progress.base.store(0, Ordering::Relaxed);
                        self.progress.received.store(0, Ordering::Relaxed);
                        *self.progress.restarted.lock().unwrap() = Some((etag, total));
                    }
                    self.file = Some(file);
                    self.progress.accepted.store(true, Ordering::Relaxed);
                }
                Err(e) => {
                    self.io_error = Some(e.to_string());
                    reply = Reply::Reject(tr("could not write the file"));
                }
            }
        }
        self.reply = Some(reply);
    }
}

impl Handler for Transfer {
    fn header(&mut self, line: &[u8]) -> bool {
        let line = String::from_utf8_lossy(line);
        let line = line.trim_end();
        if line.starts_with("HTTP/") {
            // A new response (e.g. after `100 Continue`) replaces the previous one.
            self.status = line.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
            self.headers.clear();
        } else if let Some((name, value)) = line.split_once(':') {
            self.headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
        true
    }

    fn write(&mut self, data: &[u8]) -> Result<usize, WriteError> {
        if self.reply.is_none() {
            self.open();
        }
        // The body of a redirect or an "already complete" answer is of no use.
        if matches!(self.reply, Some(Reply::Redirect | Reply::Complete)) {
            return Ok(data.len());
        }
        let Some(file) = self.file.as_mut() else { return Ok(0) };
        if self.progress.stopping() {
            return Ok(0);
        }
        if let Err(e) = file.write_all(data) {
            self.io_error = Some(e.to_string());
            return Ok(0);
        }
        self.progress.received.fetch_add(data.len() as u64, Ordering::Relaxed);
        Ok(data.len())
    }

    fn progress(&mut self, _: f64, _: f64, _: f64, _: f64) -> bool {
        !self.progress.stopping()
    }
}

fn configure(easy: &mut Easy2<Transfer>, offset: u64) -> Result<(), curl::Error> {
    let job = &easy.get_ref().job;
    let (url, agent, proxy) = (job.url.clone(), job.user_agent.clone(), job.proxy.clone());
    let mut headers = List::new();
    for header in &job.headers {
        headers.append(header)?;
    }
    if offset > 0 {
        headers.append(&format!("Range: bytes={offset}-"))?;
        headers.append(&format!("If-Range: {}", job.etag))?;
    }
    easy.url(&url)?;
    easy.useragent(&agent)?;
    easy.proxy(&proxy)?;
    easy.http_headers(headers)?;
    easy.connect_timeout(CONNECT_TIMEOUT)?;
    easy.low_speed_limit(1)?;
    easy.low_speed_time(STALL_TIMEOUT)?;
    easy.progress(true)?;
    Ok(())
}

fn run(job: Job, progress: Arc<Progress>) -> Outcome {
    if !job.url.starts_with("http://") && !job.url.starts_with("https://") {
        return Outcome::Failed(tr("unsupported address"));
    }
    let offset = if job.probe { 0 } else { std::fs::metadata(&job.partial).map_or(0, |m| m.len()) };
    progress.base.store(offset, Ordering::Relaxed);
    progress.received.store(offset, Ordering::Relaxed);
    if offset > 0 && offset == job.total {
        return Outcome::Complete;
    }
    let mut easy = Easy2::new(Transfer {
        job,
        offset,
        status: 0,
        headers: HashMap::new(),
        reply: None,
        file: None,
        io_error: None,
        progress: progress.clone(),
    });
    if let Err(e) = configure(&mut easy, offset) {
        return Outcome::Failed(e.to_string());
    }
    let result = easy.perform();
    // An empty body never reaches `write`.
    if result.is_ok() && easy.get_ref().reply.is_none() {
        easy.get_mut().open();
    }
    let redirect = easy.redirect_url().ok().flatten().map(String::from);
    let transfer = easy.get_mut();
    if progress.stopping() {
        return Outcome::Stopped;
    }
    if let Some(e) = &transfer.io_error {
        return Outcome::Failed(trf("could not write: {error}", &[("error", &e.to_string())]));
    }
    match &transfer.reply {
        Some(Reply::Reject(reason)) => return Outcome::Failed(reason.clone()),
        Some(Reply::Redirect) => {
            return redirect.map_or_else(|| Outcome::Failed(tr("redirect without a destination")), Outcome::Redirect)
        }
        Some(Reply::Complete) => return Outcome::Complete,
        _ => {}
    }
    let size = progress.received.load(Ordering::Relaxed);
    let total = transfer.job.total;
    // Dropping the file closes it before the owner renames it.
    transfer.file = None;
    match result {
        _ if total > 0 && size < total => Outcome::Failed(tr("The connection dropped before finishing")),
        _ if total > 0 && size > total => Outcome::Failed(tr("the server sent more data than announced")),
        Err(e) => Outcome::Failed(e.description().to_string()),
        Ok(()) => Outcome::Complete,
    }
}

/// Starts the transfer on its own thread.
pub fn start(job: Job) -> Arc<Progress> {
    let progress = Arc::new(Progress::default());
    let shared = progress.clone();
    std::thread::spawn(move || {
        let outcome = run(job, shared.clone());
        *shared.outcome.lock().unwrap() = Some(outcome);
    });
    progress
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::path::Path;

    const BODY: &[u8] = b"0123456789abcdefghij";

    /// Answers one request with `reply(request headers)` and closes the connection.
    fn server(reply: impl Fn(&str) -> Vec<u8> + Send + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/f", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            while reader.read_line(&mut request).unwrap() > 2 {}
            let _ = stream.write_all(&reply(&request));
        });
        url
    }

    fn response(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
        let mut out = format!("HTTP/1.1 {status}\r\nConnection: close\r\n{headers}\r\n").into_bytes();
        out.extend_from_slice(body);
        out
    }

    fn partial(name: &str, content: &[u8]) -> PathBuf {
        let path = std::env::temp_dir().join(format!("cetro-http-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        if !content.is_empty() {
            std::fs::write(&path, content).unwrap();
        }
        path
    }

    fn job(url: String, partial: &Path, probe: bool) -> Job {
        Job {
            url,
            headers: vec!["Cookie: s=ok".into()],
            user_agent: "test".into(),
            proxy: String::new(),
            partial: partial.into(),
            etag: "\"v1\"".into(),
            total: BODY.len() as u64,
            probe,
        }
    }

    fn finish(job: Job) -> (Outcome, Arc<Progress>) {
        let progress = Arc::new(Progress::default());
        (run(job, progress.clone()), progress)
    }

    #[test]
    fn resumes_from_the_partial_file_with_a_conditional_range() {
        let url = server(|request| {
            assert!(request.contains("Range: bytes=8-"), "{request}");
            assert!(request.contains("If-Range: \"v1\""), "{request}");
            assert!(request.contains("Cookie: s=ok"), "{request}");
            response("206 Partial Content", "Content-Range: bytes 8-19/20\r\nContent-Length: 12\r\nETag: \"v1\"\r\n", &BODY[8..])
        });
        let file = partial("resume", &BODY[..8]);
        let (outcome, progress) = finish(job(url, &file, false));
        assert_eq!(outcome, Outcome::Complete);
        assert_eq!(std::fs::read(&file).unwrap(), BODY);
        assert_eq!(progress.base.load(Ordering::Relaxed), 8);
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn a_changed_file_starts_over() {
        let url = server(|_| response("200 OK", "Content-Length: 3\r\nETag: \"v2\"\r\n", b"new"));
        let file = partial("changed", &BODY[..8]);
        let (outcome, progress) = finish(job(url, &file, false));
        assert_eq!(outcome, Outcome::Complete);
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        assert_eq!(progress.take_restart(), Some((Some("\"v2\"".into()), 3)));
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn a_cut_connection_keeps_what_arrived() {
        let url = server(|_| response("200 OK", "Content-Length: 20\r\nETag: \"v1\"\r\n", &BODY[..5]));
        let file = partial("cut", b"");
        let (outcome, progress) = finish(job(url, &file, false));
        assert!(matches!(outcome, Outcome::Failed(_)), "{outcome:?}");
        assert!(progress.accepted.load(Ordering::Relaxed));
        assert_eq!(std::fs::read(&file).unwrap(), &BODY[..5]);
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn a_probe_rejects_another_response_without_writing() {
        let url = server(|_| response("200 OK", "Content-Length: 5\r\n", b"login"));
        let file = partial("probe", b"");
        let (outcome, progress) = finish(job(url, &file, true));
        assert!(matches!(outcome, Outcome::Failed(_)), "{outcome:?}");
        assert!(!progress.accepted.load(Ordering::Relaxed));
        assert!(!file.exists());
    }

    #[test]
    fn redirects_are_handed_back_to_the_caller() {
        let url = server(|_| response("302 Found", "Location: /other\r\nContent-Length: 0\r\n", b""));
        let expected = url.replace("/f", "/other");
        let file = partial("redirect", &BODY[..8]);
        let (outcome, _) = finish(job(url, &file, false));
        assert_eq!(outcome, Outcome::Redirect(expected));
        assert_eq!(std::fs::read(&file).unwrap(), &BODY[..8]);
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn mismatched_ranges_and_weak_tags_are_refused() {
        let file = partial("judge", b"");
        let job = job("http://x/".into(), &file, false);
        let headers: HashMap<_, _> = [("content-range".to_string(), "bytes 0-19/20".to_string())].into();
        assert!(matches!(judge(&job, 8, 206, &headers), Reply::Reject(_)));
        assert!(matches!(judge(&job, 8, 404, &HashMap::new()), Reply::Reject(_)));
        assert_eq!(judge(&job, 20, 416, &HashMap::new()), Reply::Complete);
        assert_eq!(strong_etag(" \"a\" "), Some("\"a\""));
        assert_eq!(strong_etag("W/\"a\""), None);
    }
}
