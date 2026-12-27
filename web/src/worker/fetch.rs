//! The browser's requests to an LLM: straight from this page to the service, which has to allow it.
//! And the waits between them.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use js_sys::{Promise, Uint8Array};
use subcheck_core::llm::Fault;
use subcheck_core::llm::wire::{NoAnswer, Request, Response, Wire, retry_after};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{AbortController, Headers, RequestInit};

use super::scope;

pub struct Fetch;

/// Gives a request up when it is let go of, by its time running out or by a cancelled scan; after
/// its answer, that does nothing.
struct Giving {
    up: AbortController,
    timer: i32,
    _expired: Closure<dyn FnMut()>,
}

impl Drop for Giving {
    fn drop(&mut self) {
        scope().clear_timeout_with_handle(self.timer);
        self.up.abort();
    }
}

impl Wire for Fetch {
    /// Of `cancel` nothing: a cancelled scan lets go of the future, which gives the request up.
    async fn send(
        &self,
        request: Request,
        _cancel: Option<&AtomicBool>,
    ) -> Result<Response, NoAnswer> {
        let late = Rc::new(Cell::new(false));
        match answer(&request, &late).await {
            Ok(answer) => Ok(answer),
            Err(_) if late.get() => Err(NoAnswer {
                why: request.timed_out(),
                untracked: false,
                fault: None,
            }),
            // The browser tells a page no more than that it failed.
            Err(Failed::Sending) => Err(NoAnswer {
                why: format!(
                    "no answer from {} that this page may read: it is not running or not \
                     reachable, or it does not allow requests from {}",
                    request.shown(),
                    js_sys::Reflect::get(&scope(), &"origin".into())
                        .ok()
                        .and_then(|o| o.as_string())
                        .unwrap_or_else(|| "this page".into())
                ),
                untracked: true,
                fault: Some(Fault::NoAnswer),
            }),
            Err(Failed::Reading) => Err(NoAnswer {
                why: format!("{}: the connection broke off", request.shown()),
                untracked: false,
                fault: Some(Fault::Dropped),
            }),
        }
    }

    async fn pause(&self, wait: Duration, over: &dyn Fn() -> bool) {
        if !over() {
            rest(wait).await;
        }
    }
}

/// Stops the browser's timer when it is let go of.
struct Timer(i32);

impl Drop for Timer {
    fn drop(&mut self) {
        scope().clear_timeout_with_handle(self.0);
    }
}

/// `wait` in the milliseconds a browser's timer takes: at most 24 days, far over any wait here.
fn millis(wait: Duration) -> i32 {
    i32::try_from(wait.as_millis()).unwrap_or(i32::MAX)
}

/// Done once `wait` has passed; let go of before, it leaves no timer.
pub async fn rest(wait: Duration) {
    let mut timer = None;
    let passed = Promise::new(&mut |done, _| {
        timer = scope()
            .set_timeout_with_callback_and_timeout_and_arguments_0(&done, millis(wait))
            .ok()
            .map(Timer);
    });
    // With no timer nothing would end the wait.
    if timer.is_some() {
        let _ = JsFuture::from(passed).await;
    }
}

enum Failed {
    Sending,
    Reading,
}

async fn answer(request: &Request, late: &Rc<Cell<bool>>) -> Result<Response, Failed> {
    let up = AbortController::new().map_err(|_| Failed::Sending)?;
    let expired = Closure::<dyn FnMut()>::new({
        let (up, late) = (up.clone(), Rc::clone(late));
        move || {
            late.set(true);
            up.abort();
        }
    });
    let timer = scope()
        .set_timeout_with_callback_and_timeout_and_arguments_0(
            expired.as_ref().unchecked_ref(),
            millis(request.timeout),
        )
        .map_err(|_| Failed::Sending)?;
    let init = RequestInit::new();
    init.set_signal(Some(&up.signal()));
    let _giving = Giving {
        up,
        timer,
        _expired: expired,
    };

    let headers = Headers::new().map_err(|_| Failed::Sending)?;
    for (name, value) in &request.headers {
        headers.set(name, value).map_err(|_| Failed::Sending)?;
    }
    if let Some((kind, body)) = &request.body {
        headers
            .set("content-type", kind)
            .map_err(|_| Failed::Sending)?;
        init.set_method("POST");
        init.set_body(&Uint8Array::from(&body[..]));
    }
    init.set_headers(&headers);
    let asked = scope().fetch_with_str_and_init(&request.url(), &init);
    let response = JsFuture::from(asked).await.map_err(|_| Failed::Sending)?;
    let response: web_sys::Response = response.unchecked_into();
    let text = response.text().map_err(|_| Failed::Reading)?;
    let text = JsFuture::from(text).await.map_err(|_| Failed::Reading)?;
    // A service on another origin has to let a page read the header; one that does not is waited for
    // as one that names no time.
    let wait = response.headers().get("retry-after").ok().flatten();
    Ok(Response {
        status: response.status(),
        text: text.as_string().unwrap_or_default(),
        retry_after: wait.as_deref().and_then(retry_after),
    })
}
