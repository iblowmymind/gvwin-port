//! DBA.EXE (stream server 0x70, "Database Access Server"): GlobalView's database access
//! through ODBC (docs/dba-re.md). The host's ODBC driver manager is loaded when a connection is
//! made: odbc32.dll on Windows, unixODBC (libodbc) or iODBC on Linux and macOS. Requests and
//! replies are as DBA.EXE made them; values travel as text, dates and times as
//! `DD-Mon-YY HH:MM:SS`.
use mesa::agents::StreamService;
use super::xccs;
use std::ffi::c_void;

pub const SERVER: u32 = 0x70;

type H = *mut c_void;
const SQL_NO_DATA: i16 = 100;
const SQL_NULL_DATA: isize = -1;

fn ok(r: i16) -> bool {
    r == 0 || r == 1
}

/// The ODBC 3 entry points this service uses.
struct Odbc {
    _lib: libloading::Library,
    alloc_handle: unsafe extern "system" fn(i16, H, *mut H) -> i16,
    free_handle: unsafe extern "system" fn(i16, H) -> i16,
    set_env_attr: unsafe extern "system" fn(H, i32, H, i32) -> i16,
    set_connect_attr: unsafe extern "system" fn(H, i32, H, i32) -> i16,
    driver_connect: unsafe extern "system" fn(H, H, *const u8, i16, *mut u8, i16, *mut i16, u16) -> i16,
    disconnect: unsafe extern "system" fn(H) -> i16,
    exec_direct: unsafe extern "system" fn(H, *const u8, i32) -> i16,
    prepare: unsafe extern "system" fn(H, *const u8, i32) -> i16,
    execute: unsafe extern "system" fn(H) -> i16,
    tables: unsafe extern "system" fn(H, *const u8, i16, *const u8, i16, *const u8, i16, *const u8, i16) -> i16,
    num_result_cols: unsafe extern "system" fn(H, *mut i16) -> i16,
    describe_col: unsafe extern "system" fn(H, u16, *mut u8, i16, *mut i16, *mut i16, *mut usize, *mut i16, *mut i16) -> i16,
    fetch: unsafe extern "system" fn(H) -> i16,
    get_data: unsafe extern "system" fn(H, u16, i16, *mut c_void, isize, *mut isize) -> i16,
    free_stmt: unsafe extern "system" fn(H, u16) -> i16,
    end_tran: unsafe extern "system" fn(i16, H, i16) -> i16,
    get_diag_rec: unsafe extern "system" fn(i16, H, i16, *mut u8, *mut i32, *mut u8, i16, *mut i16) -> i16,
}

impl Odbc {
    fn load() -> Result<Odbc, String> {
        let names: &[&str] = if cfg!(windows) {
            &["odbc32.dll"]
        } else if cfg!(target_os = "macos") {
            &["libiodbc.2.dylib", "libodbc.2.dylib", "/usr/local/lib/libodbc.2.dylib", "/opt/homebrew/lib/libodbc.2.dylib"]
        } else {
            &["libodbc.so.2", "libodbc.so.1", "libodbc.so", "libiodbc.so.2"]
        };
        let lib = names
            .iter()
            .find_map(|n| unsafe { libloading::Library::new(n) }.ok())
            .ok_or_else(|| format!("no ODBC driver manager ({} not found)", names[0]))?;
        unsafe {
            macro_rules! f {
                ($n:literal) => {
                    std::mem::transmute(*lib.get::<*const ()>($n).map_err(|e| e.to_string())?)
                };
            }
            Ok(Odbc {
                alloc_handle: f!(b"SQLAllocHandle\0"),
                free_handle: f!(b"SQLFreeHandle\0"),
                set_env_attr: f!(b"SQLSetEnvAttr\0"),
                set_connect_attr: f!(b"SQLSetConnectAttr\0"),
                driver_connect: f!(b"SQLDriverConnect\0"),
                disconnect: f!(b"SQLDisconnect\0"),
                exec_direct: f!(b"SQLExecDirect\0"),
                prepare: f!(b"SQLPrepare\0"),
                execute: f!(b"SQLExecute\0"),
                tables: f!(b"SQLTables\0"),
                num_result_cols: f!(b"SQLNumResultCols\0"),
                describe_col: f!(b"SQLDescribeCol\0"),
                fetch: f!(b"SQLFetch\0"),
                get_data: f!(b"SQLGetData\0"),
                free_stmt: f!(b"SQLFreeStmt\0"),
                end_tran: f!(b"SQLEndTran\0"),
                get_diag_rec: f!(b"SQLGetDiagRec\0"),
                _lib: lib,
            })
        }
    }
}

/// A described result column: SQL type, GlobalView field type, precision, name.
struct Col {
    sql_type: i16,
    /// the column size from SQLDescribeCol (DBA's bound length, col+0x14)
    size: usize,
}

pub struct Dba {
    odbc: Option<Odbc>,
    env: H,
    dbc: H,
    stmt: H,
    cols: Vec<Col>,
    /// the columns GlobalView bound (command 7, context +0x2ee)
    bound: usize,
    /// the next column of the current row (+0x2f2), rows fetched (+0x2f4), row limit (+0x2f6)
    col: usize,
    rows: u16,
    limit: u16,
    warn: u16,
    done: bool,
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// DBA's field type for an SQL type (0x2dde).
fn gv_type(sql: i16) -> u16 {
    match sql {
        2 => 1,
        -6 | 3 | 4 | 5 => 3,
        7 => 6,
        6 | 8 => 7,
        10 | 92 => 8,
        9 | 11 | 91 | 93 => 9,
        _ => 111,
    }
}

fn words(v: &[u16]) -> Vec<u8> {
    v.iter().flat_map(|w| w.to_le_bytes()).collect()
}

impl Default for Dba {
    fn default() -> Self {
        Dba { odbc: None, env: std::ptr::null_mut(), dbc: std::ptr::null_mut(), stmt: std::ptr::null_mut(), cols: Vec::new(), bound: 0, col: 0, rows: 0, limit: 0, warn: 0, done: false }
    }
}

impl Dba {
    fn diag(&self, ty: i16, h: H) -> String {
        let Some(o) = &self.odbc else { return String::new() };
        let mut state = [0u8; 6];
        let mut msg = [0u8; 512];
        let (mut native, mut len) = (0i32, 0i16);
        unsafe { (o.get_diag_rec)(ty, h, 1, state.as_mut_ptr(), &mut native, msg.as_mut_ptr(), msg.len() as i16, &mut len) };
        String::from_utf8_lossy(&msg[..(len.max(0) as usize).min(msg.len())]).into_owned()
    }

    /// DBA showed ODBC errors in a message box on the PC (0x2c2e).
    fn report(&self, ty: i16, h: H) {
        eprintln!("database access: {}", self.diag(ty, h));
    }

    fn connect(&mut self, s: &str) -> bool {
        if self.odbc.is_none() {
            match Odbc::load() {
                Ok(o) => self.odbc = Some(o),
                Err(e) => {
                    eprintln!("database access: {e}");
                    return false;
                }
            }
        }
        let o = self.odbc.as_ref().unwrap();
        unsafe {
            if !ok((o.alloc_handle)(1, std::ptr::null_mut(), &mut self.env)) {
                return false;
            }
            (o.set_env_attr)(self.env, 200, 3usize as H, 0);
            if !ok((o.alloc_handle)(2, self.env, &mut self.dbc)) {
                return false;
            }
            let mut out = [0u8; 512];
            let mut len = 0i16;
            // SQL_DRIVER_NOPROMPT: there is no window to show a driver's dialog in
            let r = (o.driver_connect)(self.dbc, std::ptr::null_mut(), s.as_ptr(), s.len() as i16, out.as_mut_ptr(), out.len() as i16, &mut len, 0);
            if !ok(r) {
                self.report(2, self.dbc);
                return false;
            }
            // SQL_AUTOCOMMIT on
            (o.set_connect_attr)(self.dbc, 102, 1usize as H, 0);
        }
        true
    }

    fn statement(&mut self) -> bool {
        if !self.stmt.is_null() {
            unsafe { (self.odbc.as_ref().unwrap().free_stmt)(self.stmt, 0) };
            return true;
        }
        let Some(o) = &self.odbc else { return false };
        unsafe { ok((o.alloc_handle)(3, self.dbc, &mut self.stmt)) }
    }

    fn disconnect(&mut self) {
        if let Some(o) = &self.odbc {
            unsafe {
                if !self.stmt.is_null() {
                    (o.free_handle)(3, self.stmt);
                }
                if !self.dbc.is_null() {
                    (o.disconnect)(self.dbc);
                    (o.free_handle)(2, self.dbc);
                }
                if !self.env.is_null() {
                    (o.free_handle)(1, self.env);
                }
            }
        }
        self.stmt = std::ptr::null_mut();
        self.dbc = std::ptr::null_mut();
        self.env = std::ptr::null_mut();
        self.cols.clear();
    }

    /// Command 6: run a query and describe its columns.
    fn query(&mut self, text: &str) -> Vec<u8> {
        let mut err = 0u16;
        let mut warn = 0u16;
        let mut body = Vec::new();
        self.cols.clear();
        self.bound = 0;
        if self.odbc.is_none() || !self.statement() {
            return words(&[6, 0, 0, 1, 0]);
        }
        let o = self.odbc.as_ref().unwrap();
        let lists_tables = ["SELECT table_name FROM cat", "SELECT TABLES", "select tables"].contains(&text.trim());
        let r = unsafe {
            if lists_tables {
                let types = b"'TABLE','SYSTEM TABLE'";
                (o.tables)(self.stmt, std::ptr::null(), 0, std::ptr::null(), 0, std::ptr::null(), 0, types.as_ptr(), types.len() as i16)
            } else {
                (o.exec_direct)(self.stmt, text.as_ptr(), text.len() as i32)
            }
        };
        if !ok(r) {
            self.report(3, self.stmt);
            return words(&[6, 0, 0, 1, 0]);
        }
        warn |= (r == 1) as u16;
        let mut n = 0i16;
        unsafe { (o.num_result_cols)(self.stmt, &mut n) };
        for c in 1..=n.max(0) as u16 {
            let mut name = [0u8; 256];
            let (mut nl, mut ty, mut digits, mut nullable) = (0i16, 0i16, 0i16, 0i16);
            let mut size = 0usize;
            let r = unsafe { (o.describe_col)(self.stmt, c, name.as_mut_ptr(), name.len() as i16, &mut nl, &mut ty, &mut size, &mut digits, &mut nullable) };
            if !ok(r) {
                err = 1;
                break;
            }
            let nm = &name[..(nl.max(0) as usize).min(255)];
            // 0x1f13: the name goes through the ANSI -> XCCS table (0xac0, the same as
            // PCFILACC's); its length word becomes the converted length, but the next column
            // follows the original length (DBA's own quirk: only matters for accented names)
            let conv = xccs::from_ansi(nm);
            body.extend(words(&[gv_type(ty), size.min(0x3fff) as u16, conv.len().max(nm.len()) as u16]));
            body.extend(&conv[..nm.len()]);
            self.cols.push(Col { sql_type: ty, size });
        }
        let mut b = words(&[6, n as u16, warn, err, n as u16]);
        if err == 0 {
            b.extend(body);
        }
        b
    }

    /// SQLFetch: Ok(true) a row, Ok(false) no more rows, Err(()) an error (reported).
    fn fetch(&mut self) -> Result<bool, ()> {
        let Some(o) = &self.odbc else { return Err(()) };
        if self.stmt.is_null() {
            return Err(());
        }
        let r = unsafe { (o.fetch)(self.stmt) };
        if r == SQL_NO_DATA {
            return Ok(false);
        }
        if !ok(r) {
            self.report(3, self.stmt);
            return Err(());
        }
        if r == 1 {
            self.warn = 1;
        }
        Ok(true)
    }

    /// Command 8 (0x2526): {8, row limit}; fetch the first row. Reply {8, warning, error,
    /// row found}.
    fn start_fetch(&mut self, limit: u16) -> Vec<u8> {
        self.limit = limit;
        self.warn = 0;
        let (err, found) = match self.fetch() {
            Ok(true) => (0, 1),
            Ok(false) => {
                self.bound = 0;
                (0, 0)
            }
            Err(()) => (1, 0),
        };
        self.rows = 0;
        self.col = 0;
        words(&[8, self.warn, err, found])
    }

    /// Command 10 (0x2812): the next column value of the current row, fetching the next row
    /// when all columns were sent; reply {0xa, warning, status, 1, length} and the value, or
    /// an 8-byte {0xa, warning, status, row} at the end (status 0x1cb2: no more rows, or the
    /// row limit reached; 1: an error).
    fn next_value(&mut self) -> Vec<u8> {
        if self.col >= self.bound {
            if self.rows == self.limit.wrapping_sub(1) {
                return words(&[0xa, self.warn, 0x1cb2, self.rows]);
            }
            self.rows += 1;
            self.col = 0;
            match self.fetch() {
                Ok(true) => {}
                Ok(false) => {
                    let row = if self.bound != 0 { self.rows } else { 0 };
                    self.bound = 0;
                    return words(&[0xa, self.warn, 0x1cb2, row]);
                }
                Err(()) => return words(&[0xa, self.warn, 1, 0]),
            }
        }
        let c = self.col;
        self.col += 1;
        let v = self.value(c).unwrap_or_default();
        let mut b = words(&[0xa, self.warn, 0, 1, v.len() as u16]);
        b.extend(v);
        b
    }

    /// Column `c`'s value as DBA writes it (table 0x2ba6), None for NULL: dates and times
    /// formatted (0x2ee0), character columns through the ANSI -> XCCS table at their bound
    /// length, binary ones as bytes, the rest as their text.
    fn value(&self, c: usize) -> Option<Vec<u8>> {
        let o = self.odbc.as_ref()?;
        let col = self.cols.get(c)?;
        let n = c as u16 + 1;
        unsafe {
            match col.sql_type {
                9 | 10 | 11 | 91 | 92 | 93 => {
                    // SQL_C_TYPE_TIMESTAMP: year, month, day, hour, minute, second, fraction
                    let mut ts = [0u16; 8];
                    let mut ind = 0isize;
                    (o.get_data)(self.stmt, n, 93, ts.as_mut_ptr() as *mut c_void, 16, &mut ind);
                    (ind != SQL_NULL_DATA).then(|| {
                        let date = format!("{:02}-{}-{:02}", ts[2], MONTHS[(ts[1].clamp(1, 12) - 1) as usize], ts[0] % 100);
                        let time = format!("{:02}:{:02}:{:02}", ts[3], ts[4], ts[5]);
                        match col.sql_type {
                            9 | 91 => date,
                            10 | 92 => time,
                            _ => format!("{date} {time}"),
                        }
                        .into_bytes()
                    })
                }
                -2 | -3 | -4 => {
                    let mut buf = vec![0u8; col.size.clamp(1, 0x7fff)];
                    let mut ind = 0isize;
                    (o.get_data)(self.stmt, n, -2, buf.as_mut_ptr() as *mut c_void, buf.len() as isize, &mut ind);
                    (ind != SQL_NULL_DATA).then(|| {
                        buf.truncate((ind.max(0) as usize).min(buf.len()));
                        buf
                    })
                }
                t => {
                    let mut buf = vec![0u8; 0x7fff];
                    let mut ind = 0isize;
                    (o.get_data)(self.stmt, n, 1, buf.as_mut_ptr() as *mut c_void, buf.len() as isize, &mut ind);
                    (ind != SQL_NULL_DATA).then(|| {
                        let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                        buf.truncate(len);
                        if matches!(t, 1 | 12 | -1) {
                            buf.truncate(col.size.max(1));
                            xccs::from_ansi(&buf)
                        } else {
                            buf
                        }
                    })
                }
            }
        }
    }

    /// Command 4 (0x3ade): {autocommit, commit flag, text length, text}. SQL_AUTOCOMMIT from
    /// the request, SQLExecDirect; a statement that does not return SQL_SUCCESS is committed
    /// when the flag is 1, else reported. Reply {4, warning, error, 1}.
    fn exec(&mut self, autocommit: u16, commit: u16, text: &str) -> Vec<u8> {
        if self.odbc.is_none() || !self.statement() {
            return words(&[4, 0, 1, 1]);
        }
        let o = self.odbc.as_ref().unwrap();
        let r = unsafe {
            (o.set_connect_attr)(self.dbc, 102, autocommit as usize as H, 0);
            (o.exec_direct)(self.stmt, text.as_ptr(), text.len() as i32)
        };
        let (mut warn, mut err) = (0, 0);
        if r != 0 {
            if commit == 1 {
                unsafe { (o.end_tran)(2, self.dbc, 0) };
            } else {
                self.report(3, self.stmt);
                if r == 1 {
                    warn = 1;
                } else {
                    err = 1;
                }
            }
        }
        words(&[4, warn, err, 1])
    }

    fn prepare(&mut self, text: &str) -> u16 {
        if self.odbc.is_none() || !self.statement() {
            return 1;
        }
        let o = self.odbc.as_ref().unwrap();
        let r = unsafe { (o.prepare)(self.stmt, text.as_ptr(), text.len() as i32) };
        if ok(r) {
            0
        } else {
            self.report(3, self.stmt);
            1
        }
    }

    fn execute(&mut self) -> u16 {
        let Some(o) = &self.odbc else { return 1 };
        if self.stmt.is_null() {
            return 1;
        }
        let r = unsafe { (o.execute)(self.stmt) };
        if ok(r) || r == SQL_NO_DATA {
            0
        } else {
            self.report(3, self.stmt);
            1
        }
    }
}

fn word(rec: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([rec.get(at).copied().unwrap_or(0), rec.get(at + 1).copied().unwrap_or(0)])
}

/// The text of a request: its length at `at`, the characters after it (command 6 at +4;
/// commands 4 and 5 at +8, after their option words).
fn text_at(rec: &[u8], at: usize) -> String {
    let n = word(rec, at) as usize;
    let t = rec.get(at + 2..(at + 2 + n).min(rec.len())).unwrap_or(&[]);
    t.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect()
}

impl StreamService for Dba {
    fn receive(&mut self, rec: &[u8], _sst: Option<u8>) -> Vec<Vec<u8>> {
        if rec.len() < 4 {
            return Vec::new();
        }
        let cmd = u16::from_le_bytes([rec[2], rec[3]]) & 0x7fff;
        let reply = match cmd {
            1 => {
                let end = (u16::from_le_bytes([rec[0], rec[1]]) as usize).clamp(4, rec.len());
                let s: String = rec[4..end].iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
                let st = if self.connect(&s) { 0 } else { 1 };
                words(&[0, st, 0])
            }
            2 => {
                self.disconnect();
                words(&[0x4d2, 0, 0, 0])
            }
            3 => {
                self.disconnect();
                self.done = true;
                return Vec::new();
            }
            4 => self.exec(word(rec, 4), word(rec, 6), &text_at(rec, 8)),
            // 0x3cf6: {-, parameter count, text length, text, the parameters}
            5 => {
                let st = self.prepare(&text_at(rec, 8));
                words(&[5, st, 0, st])
            }
            6 => self.query(&text_at(rec, 4)),
            // 0x2068: {7, column count, the columns' display lengths}
            7 => {
                let n = word(rec, 4);
                self.bound = (n as usize).min(self.cols.len());
                words(&[7, 0, 0, (n == 0) as u16, n])
            }
            8 => {
                self.start_fetch(word(rec, 4))
            }
            10 => self.next_value(),
            9 => {
                if let (Some(o), false) = (&self.odbc, self.stmt.is_null()) {
                    unsafe { (o.free_stmt)(self.stmt, 0) };
                }
                self.cols.clear();
                words(&[9, 0, 0, 1])
            }
            11 => {
                let st = self.execute();
                words(&[0xb, st, st, st])
            }
            _ => return Vec::new(),
        };
        vec![reply]
    }

    fn finished(&self) -> bool {
        self.done
    }

    fn closed(&mut self) {
        self.disconnect();
    }
}

impl Drop for Dba {
    fn drop(&mut self) {
        self.disconnect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(cmd: u16, body: &[u8]) -> Vec<u8> {
        let mut r = words(&[0, cmd]);
        r.extend(body);
        let n = r.len() as u16;
        r[0..2].copy_from_slice(&n.to_le_bytes());
        r
    }

    fn textreq(cmd: u16, t: &str) -> Vec<u8> {
        let mut b = (t.len() as u16).to_le_bytes().to_vec();
        b.extend(t.bytes());
        req(cmd, &b)
    }

    /// GlobalView's command 4: autocommit on, no commit flag, the statement.
    fn execreq(t: &str) -> Vec<u8> {
        let mut b = words(&[1, 0, t.len() as u16]);
        b.extend(t.bytes());
        req(4, &b)
    }

    #[test]
    fn sqlite_through_odbc() {
        // needs unixODBC with the SQLite3 driver (skipped where it is not installed)
        if let Err(e) = Odbc::load() {
            eprintln!("skipped: {e}");
            return;
        }
        if !std::path::Path::new("/usr/lib/x86_64-linux-gnu/odbc/libsqlite3odbc.so").exists() {
            eprintln!("skipped: no SQLite3 ODBC driver");
            return;
        }
        let db = std::env::temp_dir().join(format!("gvwin-dba-{}.db", std::process::id()));
        let mut s = Dba::default();
        let conn = format!("Driver=/usr/lib/x86_64-linux-gnu/odbc/libsqlite3odbc.so;Database={}", db.display());
        assert_eq!(s.receive(&req(1, conn.as_bytes()), None), vec![words(&[0, 0, 0])]);
        assert_eq!(s.receive(&execreq("CREATE TABLE t (name VARCHAR(20), n INTEGER, d DATE)"), None), vec![words(&[4, 0, 0, 1])]);
        assert_eq!(s.receive(&execreq("INSERT INTO t VALUES ('Xerox', 6085, '1997-11-11')"), None), vec![words(&[4, 0, 0, 1])]);
        let d = s.receive(&textreq(6, "SELECT name, n, d FROM t"), None);
        assert_eq!(&d[0][..10], &words(&[6, 3, 0, 0, 3])[..]);
        // column records follow each other without padding: {type, precision, length} + name
        assert_eq!(&d[0][10..16], &words(&[111, 20, 4])[..]);
        assert_eq!(&d[0][16..20], b"name");
        assert_eq!(&d[0][20..26], &words(&[3, 10, 1])[..]);
        assert_eq!(d[0][26], b'n');
        // bind, start with a limit of 100 rows, then one value per request
        assert_eq!(s.receive(&req(7, &words(&[3, 40, 10, 40])), None), vec![words(&[7, 0, 0, 0, 3])]);
        assert_eq!(s.receive(&req(8, &words(&[100])), None), vec![words(&[8, 0, 0, 1])]);
        let v = &s.receive(&req(10, &[]), None)[0];
        assert_eq!(&v[..10], &words(&[0xa, 0, 0, 1, 5])[..]);
        assert_eq!(&v[10..], b"Xerox");
        assert_eq!(&s.receive(&req(10, &[]), None)[0][10..], b"6085");
        assert_eq!(&s.receive(&req(10, &[]), None)[0][10..], b"11-Nov-97");
        // no second row: the end, with the number of rows
        assert_eq!(s.receive(&req(10, &[]), None), vec![words(&[0xa, 0, 0x1cb2, 1])]);
        s.receive(&req(2, &[]), None);
        let _ = std::fs::remove_file(db);
    }
}
