//! How a request to a server is sent. What subcheck asks of a server and makes of the answer is
//! one code whatever carries it: [`Blocking`], through `ureq`, on whichever thread asks, or a
//! browser's own requests, which only ever answer later and so make their caller a future.
//! [`now`] runs such a caller where nothing in it waits.

use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use super::Fault;
use crate::settings::without_secrets;

/// A `POST` of `body` when there is one, else a `GET`, to `<base>/<path>`, answered within
/// `timeout`.
pub struct Request {
    pub base: String,
    pub path: String,
    /// Those that say who asks and which API, a key among them, so nothing prints a request.
    pub headers: Vec<(&'static str, String)>,
    /// What is posted, its content type first. Shared, since a request may be made on a thread of
    /// its own, and a track's audio is too large to hold twice.
    pub body: Option<(String, Arc<Vec<u8>>)>,
    pub timeout: Duration,
    /// The server is on this machine, so no proxy stands between.
    pub direct: bool,
}

impl Request {
    pub fn url(&self) -> String {
        format!("{}/{}", self.base, self.path)
    }

    /// `base` as a message may show it: one is printed and stored with the check that failed, and
    /// the url may hold a key.
    pub fn shown(&self) -> String {
        without_secrets(&self.base)
    }

    /// What [`NoAnswer`] says when nothing took the connection.
    pub fn nothing_there(&self) -> String {
        format!(
            "nothing answering at {}: is the server running?",
            self.shown()
        )
    }

    /// What [`NoAnswer`] says once `timeout` is over.
    pub fn timed_out(&self) -> String {
        format!(
            "{}/{} timed out after {}s",
            self.shown(),
            self.path,
            self.timeout.as_secs()
        )
    }
}

/// A server's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub text: String,
    /// How long it says to wait before the server is asked again ([`retry_after`]).
    pub retry_after: Option<Duration>,
}

/// How long a `Retry-After` header's `value` says to wait, in whole seconds. One written as a date
/// is not read, and the wait is then subcheck's own ([`Pace`](super::Pace)): the APIs that send the
/// header to a call turned away send seconds.
pub fn retry_after(value: &str) -> Option<Duration> {
    value.trim().parse().ok().map(Duration::from_secs)
}

/// Why a request got no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoAnswer {
    pub why: String,
    /// The connection failed before any work ran, so the request cost nothing.
    pub untracked: bool,
    /// What that says of the server: nothing answering at its address, or a connection lost on
    /// the way. `None` for anything else, a request's own timeout too: a server that took the
    /// request and ran out of time is not known to be away.
    pub fault: Option<Fault>,
}

/// How long any request waits for its connection. A server that is up takes one at once; an address
/// that drops what is sent to it would otherwise hold each call for its whole limit, ten minutes or
/// more, before the scan can say that nothing is there. A browser has a limit of its own.
#[cfg(not(target_family = "wasm"))]
pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Sends requests.
pub trait Wire {
    /// The answer, whatever its status, since an error's text says why. A key the server echoes is
    /// left in: each path that makes a message of the text hides it there, before any cut.
    ///
    /// Once `cancel` is set the request is given up, with an error: within a moment by a wire that
    /// waits for the answer, else as soon as the future is polled. Letting go of the future gives
    /// it up too.
    fn send(
        &self,
        request: Request,
        cancel: Option<&AtomicBool>,
    ) -> impl Future<Output = Result<Response, NoAnswer>>;

    /// Waits `wait`, or until `over` says so, whichever is first: between a server's refusal and
    /// the next try.
    fn pause(&self, wait: Duration, over: &dyn Fn() -> bool) -> impl Future<Output = ()>;
}

/// The wire that has its answer by the time it returns.
pub struct Blocking;

impl Wire for Blocking {
    fn send(
        &self,
        request: Request,
        cancel: Option<&AtomicBool>,
    ) -> impl Future<Output = Result<Response, NoAnswer>> {
        std::future::ready(blocking::send(request, cancel))
    }

    fn pause(&self, wait: Duration, over: &dyn Fn() -> bool) -> impl Future<Output = ()> {
        blocking::pause(wait, over);
        std::future::ready(())
    }
}

/// What `work` comes to when everything in it is ready at once, as over [`Blocking`].
pub(crate) fn now<T>(work: impl Future<Output = T>) -> T {
    match pin!(work)
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(done) => done,
        Poll::Pending => unreachable!("a blocking request is answered once it is sent"),
    }
}

/// In a browser nothing can wait for an answer, so nothing there is sent this way.
#[cfg(target_family = "wasm")]
mod blocking {
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    use super::{NoAnswer, Request, Response};

    #[allow(clippy::needless_pass_by_value)] // as where there are threads
    pub(super) fn send(request: Request, _: Option<&AtomicBool>) -> Result<Response, NoAnswer> {
        Err(NoAnswer {
            why: format!("{}: a browser cannot wait for it here", request.shown()),
            untracked: true,
            fault: None,
        })
    }

    pub(super) fn pause(_: Duration, _: &dyn Fn() -> bool) {}
}

#[cfg(not(target_family = "wasm"))]
mod blocking {
    use std::io::{self, ErrorKind};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{OnceLock, mpsc};
    use std::thread;
    use std::time::{Duration, Instant};

    use ureq::http::Response as Answered;
    use ureq::tls::{RootCerts, TlsConfig};
    use ureq::{Agent, Body, RequestBuilder};

    use super::super::{CANCEL_POLL, Fault};
    use super::{CONNECT_TIMEOUT, NoAnswer, Request, Response, retry_after};

    /// Sends `request` and waits for the answer.
    ///
    /// One that can be cancelled is made on a thread of its own, through an agent of its own, and
    /// waited for here. Once its `cancel` is set the wait ends with an error, and the agent is shut
    /// down, which closes the connection: the thread's request ends, and a server that looks can
    /// stop generating what nobody will read. The agent is the call's alone since one that is shut
    /// down makes no further request. The thread is not joined: a host's lookup and a connection
    /// being made are not interrupted, and end by themselves.
    pub(super) fn send(
        request: Request,
        cancel: Option<&AtomicBool>,
    ) -> Result<Response, NoAnswer> {
        let Some(cancel) = cancel else {
            return over(agent(request.direct), &request).map_err(|e| no_answer(&request, &e));
        };
        let request = std::sync::Arc::new(request);
        let agent = new_agent(request.direct);
        let (answered, answer) = mpsc::channel();
        let sent = thread::Builder::new().spawn({
            let (agent, request) = (agent.clone(), request.clone());
            move || {
                // Nobody is listening once the call was cancelled.
                let _ = answered.send(over(&agent, &request));
            }
        });
        let told = if sent.is_err() {
            // No thread to be had: the request is made here, and a cancel waits for it.
            over(&agent, &request)
        } else {
            loop {
                match answer.recv_timeout(CANCEL_POLL) {
                    Ok(told) => break told,
                    Err(mpsc::RecvTimeoutError::Timeout) if !cancel.load(Ordering::Acquire) => {}
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        agent.shutdown();
                        let cancelled = io::Error::new(ErrorKind::Interrupted, "cancelled");
                        break Err(cancelled.into());
                    }
                    // The thread ended without a word, which only a panic in the request does.
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        break Err(io::Error::other("the request was lost").into());
                    }
                }
            }
        };
        told.map_err(|e| no_answer(&request, &e))
    }

    pub(super) fn pause(wait: Duration, over: &dyn Fn() -> bool) {
        let until = Instant::now() + wait;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() || over() {
                return;
            }
            thread::sleep(left.min(CANCEL_POLL));
        }
    }

    /// `request` through `agent`.
    fn over(agent: &Agent, request: &Request) -> Result<Response, ureq::Error> {
        let url = request.url();
        let mut answer = match &request.body {
            Some((kind, body)) => prepared(agent.post(&url), request)
                .header("Content-Type", kind)
                .send(&body[..]),
            None => prepared(agent.get(&url), request).call(),
        }?;
        Ok(Response {
            status: answer.status().as_u16(),
            retry_after: said_to_wait(&answer),
            text: answer.body_mut().read_to_string()?,
        })
    }

    fn said_to_wait(answer: &Answered<Body>) -> Option<Duration> {
        retry_after(answer.headers().get("retry-after")?.to_str().ok()?)
    }

    /// `to` with what `request` says of it but its body: its headers, and its timeout for the
    /// whole of it, of which its connection may take [`CONNECT_TIMEOUT`].
    fn prepared<B>(to: RequestBuilder<B>, request: &Request) -> RequestBuilder<B> {
        let to = to
            .config()
            .timeout_global(Some(request.timeout))
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .build();
        request
            .headers
            .iter()
            .fold(to, |to, (name, value)| to.header(*name, value))
    }

    /// Why `request` got no answer. A refused or unresolvable connection cost nothing; anything
    /// else, a timeout too, may have.
    pub(super) fn no_answer(request: &Request, error: &ureq::Error) -> NoAnswer {
        let shown = request.shown();
        let (why, untracked) = match error {
            // No connection within the time one may take ([`CONNECT_TIMEOUT`]), which is not the
            // request's own limit: nothing took the request, so nothing ran.
            ureq::Error::Timeout(ureq::Timeout::Connect) => (
                format!("no connection to {shown}: is the server running, and its address right?"),
                true,
            ),
            ureq::Error::Timeout(_) => (request.timed_out(), false),
            error if lookup_failed(error) => (
                format!(
                    "cannot look up the host of {shown}: is the network up, and the address right?"
                ),
                true,
            ),
            ureq::Error::ConnectionFailed => (request.nothing_there(), true),
            ureq::Error::Io(io) if io.kind() == ErrorKind::ConnectionRefused => {
                (request.nothing_there(), true)
            }
            _ => (format!("{shown}: {error}"), false),
        };
        NoAnswer {
            why,
            untracked,
            fault: fault(error),
        }
    }

    /// Whether `error` is a host name that could not be looked up. std gives a failed lookup no
    /// [`ErrorKind`] of its own that can be named, only its words, the same on every Unix.
    fn lookup_failed(error: &ureq::Error) -> bool {
        match error {
            ureq::Error::HostNotFound => true,
            ureq::Error::Io(io) => io
                .to_string()
                .starts_with("failed to lookup address information"),
            _ => false,
        }
    }

    /// See [`NoAnswer::fault`].
    pub(super) fn fault(error: &ureq::Error) -> Option<Fault> {
        match error {
            error if lookup_failed(error) => Some(Fault::NoAnswer),
            ureq::Error::ConnectionFailed | ureq::Error::Timeout(ureq::Timeout::Connect) => {
                Some(Fault::NoAnswer)
            }
            ureq::Error::Io(io) => match io.kind() {
                ErrorKind::ConnectionRefused
                | ErrorKind::HostUnreachable
                | ErrorKind::NetworkUnreachable => Some(Fault::NoAnswer),
                ErrorKind::ConnectionReset
                | ErrorKind::ConnectionAborted
                | ErrorKind::BrokenPipe
                | ErrorKind::UnexpectedEof => Some(Fault::Dropped),
                _ => None,
            },
            _ => None,
        }
    }

    /// The agent for requests to this machine (`direct`), or to the rest, that nothing cancels,
    /// each made once so that they share its connections.
    fn agent(direct: bool) -> &'static Agent {
        static DIRECT: OnceLock<Agent> = OnceLock::new();
        static PROXIED: OnceLock<Agent> = OnceLock::new();
        let agent = if direct { &DIRECT } else { &PROXIED };
        agent.get_or_init(|| new_agent(direct))
    }

    /// An agent for a server on this machine (`direct`) or any other. One on this machine is called
    /// directly, as most tools call one: a proxy set in the environment for the web would otherwise
    /// take calls to 127.0.0.1 unless `NO_PROXY` names it. Others go through the environment's
    /// proxy, which honours `NO_PROXY`.
    fn new_agent(direct: bool) -> Agent {
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::PlatformVerifier)
            .build();
        // An error status is an answer like any other, so its body, which says why, can be read.
        let config = Agent::config_builder()
            .http_status_as_error(false)
            .tls_config(tls);
        let config = if direct { config.proxy(None) } else { config };
        config.build().new_agent()
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::super::TIMEOUT;
    use super::super::server::MODELS_TIMEOUT;
    use super::*;

    #[test]
    fn a_connection_that_is_not_made_in_time_is_nothing_answering_and_costs_nothing() {
        // The time a connection may take is the same for every request, and far under a call's.
        assert_eq!(CONNECT_TIMEOUT, Duration::from_secs(30));
        assert!(CONNECT_TIMEOUT < TIMEOUT && CONNECT_TIMEOUT <= MODELS_TIMEOUT);
        let request = Request {
            base: "http://user:sk-secret@h/v1".into(),
            path: "chat/completions".into(),
            headers: Vec::new(),
            body: None,
            timeout: TIMEOUT,
            direct: false,
        };
        // Said of the address, not as the call's own limit running out, and without the key in it.
        let unmade = ureq::Error::Timeout(ureq::Timeout::Connect);
        assert_eq!(
            blocking::no_answer(&request, &unmade),
            NoAnswer {
                why: "no connection to http://h/v1: is the server running, and its address right?"
                    .into(),
                untracked: true,
                fault: Some(Fault::NoAnswer),
            }
        );
        let out_of_time = ureq::Error::Timeout(ureq::Timeout::Global);
        assert_eq!(
            blocking::no_answer(&request, &out_of_time),
            NoAnswer {
                why: "http://h/v1/chat/completions timed out after 600s".into(),
                untracked: false,
                fault: None,
            }
        );
    }

    #[test]
    fn a_failed_request_says_whether_the_server_is_away_or_the_connection_was_lost() {
        use std::io::ErrorKind;
        let io = |kind: ErrorKind| ureq::Error::Io(kind.into());
        for (error, said) in [
            (
                ureq::Error::Timeout(ureq::Timeout::Connect),
                Some(Fault::NoAnswer),
            ),
            (ureq::Error::Timeout(ureq::Timeout::Global), None),
            (ureq::Error::HostNotFound, Some(Fault::NoAnswer)),
            (ureq::Error::ConnectionFailed, Some(Fault::NoAnswer)),
            (io(ErrorKind::ConnectionRefused), Some(Fault::NoAnswer)),
            (io(ErrorKind::HostUnreachable), Some(Fault::NoAnswer)),
            (io(ErrorKind::NetworkUnreachable), Some(Fault::NoAnswer)),
            (io(ErrorKind::ConnectionReset), Some(Fault::Dropped)),
            (io(ErrorKind::ConnectionAborted), Some(Fault::Dropped)),
            (io(ErrorKind::BrokenPipe), Some(Fault::Dropped)),
            (io(ErrorKind::UnexpectedEof), Some(Fault::Dropped)),
            (io(ErrorKind::PermissionDenied), None),
            (ureq::Error::TooManyRedirects, None),
        ] {
            assert_eq!(blocking::fault(&error), said, "{error}");
        }
    }

    #[test]
    fn a_wait_is_in_whole_seconds_and_a_date_is_not_read() {
        assert_eq!(retry_after(" 7 "), Some(Duration::from_secs(7)));
        assert_eq!(retry_after("Fri, 25 Dec 2026 10:00:00 GMT"), None);
        assert_eq!(retry_after("-1"), None);
    }

    #[test]
    fn a_pause_runs_its_length_or_until_it_is_over() {
        let began = std::time::Instant::now();
        now(Blocking.pause(Duration::from_millis(120), &|| false));
        assert!(began.elapsed() >= Duration::from_millis(120));
        now(Blocking.pause(Duration::from_mins(5), &|| true));
        assert!(began.elapsed() < Duration::from_mins(1));
    }
}
