//! DDE bridge: the native counterpart of GVDDE.EXE, which made GlobalView a DDE server
//! ("CUSPDDE") for other Windows programs (Link to Visual Recall). Every DDE transaction opens
//! a new stream to Pilot's server 0x20 (GVDDE 0x3ba) carrying
//! {word kind (0 request, 1 execute, 2 poke), word n, topic, word n, item, word n, data}
//! (little-endian, no NULs; execute has no item). Pilot answers {byte 1, word status, word
//! hasData, data...}; the PC acknowledges with {0, 0}; Pilot's {byte 2} ends the transaction
//! (the stream is deleted). Status 0 = success: DDE_FACK for execute / poke, the data for a
//! request. Record types other than 1 and 2 are ignored.
use mesa::agents::StreamService;
use std::cell::RefCell;
use std::rc::Rc;

pub const SERVER: u32 = 0x20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Request = 0,
    Execute = 1,
    Poke = 2,
}

/// The outcome of a transaction: Pilot's status and data, once Pilot ended it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    pub status: u16,
    pub data: Vec<u8>,
    pub done: bool,
}

pub struct Transaction {
    request: Option<Vec<u8>>,
    result: Rc<RefCell<Outcome>>,
    done: bool,
}

impl Transaction {
    /// None if the request is too big for GVDDE (data over 0xFFFB bytes, or topic and item
    /// with the header 0x1000 bytes or more).
    pub fn new(kind: Kind, topic: &str, item: &str, data: &[u8]) -> Option<(Self, Rc<RefCell<Outcome>>)> {
        let (t, i) = (winhelp::to_ansi(topic), winhelp::to_ansi(item));
        let i = if kind == Kind::Execute { Vec::new() } else { i };
        if data.len() > 0xFFFB || t.len() + i.len() + 8 >= 0x1000 {
            return None;
        }
        let mut r = Vec::new();
        r.extend_from_slice(&(kind as u16).to_le_bytes());
        r.extend_from_slice(&(t.len() as u16).to_le_bytes());
        r.extend_from_slice(&t);
        r.extend_from_slice(&(i.len() as u16).to_le_bytes());
        r.extend_from_slice(&i);
        r.extend_from_slice(&(data.len() as u16).to_le_bytes());
        r.extend_from_slice(data);
        let result = Rc::new(RefCell::new(Outcome::default()));
        Some((Transaction { request: Some(r), result: result.clone(), done: false }, result))
    }
}

impl StreamService for Transaction {
    fn receive(&mut self, r: &[u8], _sst: Option<u8>) -> Vec<Vec<u8>> {
        match r.first() {
            Some(1) => {
                let status = u16::from_le_bytes([r.get(1).copied().unwrap_or(0), r.get(2).copied().unwrap_or(0)]);
                let has = u16::from_le_bytes([r.get(3).copied().unwrap_or(0), r.get(4).copied().unwrap_or(0)]);
                let mut o = self.result.borrow_mut();
                o.status = status;
                // hasData 0: an empty string
                o.data = if has == 0 { Vec::new() } else { r.get(5..).unwrap_or(&[]).to_vec() };
                vec![vec![0, 0]]
            }
            Some(2) => {
                self.result.borrow_mut().done = true;
                self.done = true;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }
    fn poll(&mut self) -> Vec<Vec<u8>> {
        self.request.take().into_iter().collect()
    }
    fn finished(&self) -> bool {
        self.done
    }
    fn closed(&mut self) {
        self.result.borrow_mut().done = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transaction() {
        let (mut t, res) = Transaction::new(Kind::Request, "Doc", "Title", b"").unwrap();
        assert_eq!(t.poll(), vec![[&[0u8, 0, 3, 0][..], b"Doc", &[5, 0], b"Title", &[0, 0]].concat()]);
        assert!(t.poll().is_empty());
        assert_eq!(t.receive(&[1, 0, 0, 1, 0, b'h', b'i'], None), vec![vec![0, 0]]);
        assert_eq!(t.receive(&[2], None), Vec::<Vec<u8>>::new());
        assert!(t.finished());
        assert_eq!(*res.borrow(), Outcome { status: 0, data: b"hi".to_vec(), done: true });
        let (mut e, _) = Transaction::new(Kind::Execute, "T", "ignored", b"[cmd]").unwrap();
        assert_eq!(e.poll()[0], [&[1u8, 0, 1, 0][..], b"T", &[0, 0, 5, 0], b"[cmd]"].concat());
        assert!(Transaction::new(Kind::Poke, "T", "I", &vec![0; 0x10000]).is_none());
    }
}
