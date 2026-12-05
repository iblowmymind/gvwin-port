//! GlobalView as a DDE server for other Windows programs: what GVDDE.EXE registered with DDEML
//! (service "CUSPDDE", every topic, connects always accepted; REQUEST, EXECUTE and POKE in
//! CF_TEXT; one transaction at a time, a second one gets DDE_FBUSY; no advise loops).
//!
//! GVDDE waited for Pilot's answer inside its DDE callback. Here the emulator runs on the same
//! thread as the window, so the callback cannot wait: the first call of a transaction queues it
//! and returns CBR_BLOCK; the front end runs it on Pilot's server 0x20 (hostsvc::dde) and, once
//! Pilot has answered, re-enables the callbacks so DDEML calls back with the same transaction,
//! which is then answered from the stored result.
use crate::hostsvc::dde::Kind;

/// A transaction for Pilot: kind, topic, item, data.
pub type Request = (Kind, String, String, Vec<u8>);

#[cfg(windows)]
mod imp {
    use super::{Kind, Request};
    use std::sync::Mutex;
    use windows_sys::Win32::System::DataExchange::*;
    /// winuser.h / ddeml.h values windows-sys does not export here
    const CF_TEXT: u16 = 1;
    const CBR_BLOCK: isize = -1;

    #[derive(Default)]
    struct State {
        inst: u32,
        /// queued for the front end, not yet started
        queued: Option<Request>,
        /// started on Pilot's side
        busy: bool,
        /// Pilot's answer (status, data), waiting for DDEML's second callback
        answer: Option<(u16, Vec<u8>)>,
    }
    static STATE: Mutex<Option<State>> = Mutex::new(None);

    unsafe fn query(inst: u32, h: HSZ) -> String {
        if h.is_null() {
            return String::new();
        }
        let n = DdeQueryStringW(inst, h, std::ptr::null_mut(), 0, CP_WINUNICODE as i32) as usize;
        let mut buf = vec![0u16; n + 1];
        DdeQueryStringW(inst, h, buf.as_mut_ptr(), buf.len() as u32, CP_WINUNICODE as i32);
        String::from_utf16_lossy(&buf[..n])
    }

    unsafe extern "system" fn callback(ty: u32, fmt: u32, _conv: HCONV, hsz1: HSZ, hsz2: HSZ, data: HDDEDATA, _d1: usize, _d2: usize) -> HDDEDATA {
        let mut g = STATE.lock().unwrap();
        let Some(st) = g.as_mut() else { return std::ptr::null_mut() };
        let kind = match ty {
            XTYP_CONNECT => return 1 as HDDEDATA,
            XTYP_REQUEST => Kind::Request,
            XTYP_EXECUTE => Kind::Execute,
            XTYP_POKE => Kind::Poke,
            _ => return std::ptr::null_mut(),
        };
        if kind != Kind::Execute && fmt != CF_TEXT as u32 {
            return if kind == Kind::Request { std::ptr::null_mut() } else { DDE_FNOTPROCESSED as HDDEDATA };
        }
        // second call of a blocked transaction: Pilot has answered
        if let Some((status, out)) = st.answer.take() {
            st.busy = false;
            return match kind {
                Kind::Request if status == 0 => {
                    let mut text = out;
                    text.push(0);
                    DdeCreateDataHandle(st.inst, text.as_ptr(), text.len() as u32, 0, hsz2, fmt, 0)
                }
                Kind::Request => std::ptr::null_mut(),
                _ if status == 0 => DDE_FACK as HDDEDATA,
                _ => DDE_FNOTPROCESSED as HDDEDATA,
            };
        }
        if st.busy || st.queued.is_some() {
            return DDE_FBUSY as HDDEDATA;
        }
        let topic = query(st.inst, hsz1);
        let item = if kind == Kind::Execute { String::new() } else { query(st.inst, hsz2) };
        let mut bytes = Vec::new();
        if !data.is_null() {
            let n = DdeGetData(data, std::ptr::null_mut(), 0, 0) as usize;
            bytes.resize(n, 0);
            DdeGetData(data, bytes.as_mut_ptr(), n as u32, 0);
            while bytes.last() == Some(&0) {
                bytes.pop();
            }
        }
        st.queued = Some((kind, topic, item, bytes));
        st.busy = true;
        CBR_BLOCK as HDDEDATA
    }

    pub struct HostDde {
        inst: u32,
    }
    impl HostDde {
        pub fn new() -> Option<HostDde> {
            unsafe {
                let mut inst = 0u32;
                if DdeInitializeW(&mut inst, Some(callback), APPCLASS_STANDARD | CBF_FAIL_ADVISES | CBF_SKIP_ALLNOTIFICATIONS, 0) != DMLERR_NO_ERROR {
                    return None;
                }
                *STATE.lock().unwrap() = Some(State { inst, ..Default::default() });
                let name: Vec<u16> = "CUSPDDE\0".encode_utf16().collect();
                let hsz = DdeCreateStringHandleW(inst, name.as_ptr(), CP_WINUNICODE as i32);
                if DdeNameService(inst, hsz, std::ptr::null_mut(), DNS_REGISTER).is_null() {
                    DdeUninitialize(inst);
                    *STATE.lock().unwrap() = None;
                    return None;
                }
                Some(HostDde { inst })
            }
        }
        /// A transaction a DDE client started, to be run on Pilot.
        pub fn take_request(&mut self) -> Option<Request> {
            STATE.lock().unwrap().as_mut().and_then(|s| s.queued.take())
        }
        /// Pilot's answer: DDEML calls back with the blocked transaction and gets it.
        pub fn answer(&mut self, status: u16, data: Vec<u8>) {
            if let Some(s) = STATE.lock().unwrap().as_mut() {
                s.answer = Some((status, data));
            }
            unsafe {
                DdeEnableCallback(self.inst, std::ptr::null_mut(), EC_ENABLEALL);
            }
        }
    }
    impl Drop for HostDde {
        fn drop(&mut self) {
            unsafe {
                DdeUninitialize(self.inst);
            }
            *STATE.lock().unwrap() = None;
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Request;
    /// DDE exists only on Windows; elsewhere scripts drive the protocol (`dde ...`).
    pub struct HostDde;
    impl HostDde {
        pub fn new() -> Option<HostDde> {
            None
        }
        pub fn take_request(&mut self) -> Option<Request> {
            None
        }
        pub fn answer(&mut self, _status: u16, _data: Vec<u8>) {}
    }
}

pub use imp::HostDde;
