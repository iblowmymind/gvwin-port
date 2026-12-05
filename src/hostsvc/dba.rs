//! DBA.EXE (stream server 0x70, "Database Access Server"): GlobalView's database access
//! through ODBC (docs/dba-re.md). The host's ODBC driver manager is loaded when a connection is
//! made: odbc32.dll on Windows, unixODBC (libodbc) or iODBC on Linux and macOS. Requests and
//! replies are as DBA.EXE made them; values travel as text, dates and times as
//! `DD-Mon-YY HH:MM:SS`.
use mesa::agents::StreamService;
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
}

pub struct Dba {
    odbc: Option<Odbc>,
    env: H,
    dbc: H,
    stmt: H,
    cols: Vec<Col>,
    row: u16,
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
        Dba { odbc: None, env: std::ptr::null_mut(), dbc: std::ptr::null_mut(), stmt: std::ptr::null_mut(), cols: Vec::new(), row: 0, done: false }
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
        self.row = 0;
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
            body.extend(words(&[gv_type(ty), size.min(0x3fff) as u16, nm.len() as u16]));
            body.extend(nm);
            if body.len() % 2 == 1 {
                body.push(0);
            }
            self.cols.push(Col { sql_type: ty });
        }
        let mut b = words(&[6, n as u16, warn, err, n as u16]);
        if err == 0 {
            b.extend(body);
        }
        b
    }

    /// Command 10: the next row as text values.
    fn fetch_row(&mut self) -> Vec<u8> {
        let Some(o) = &self.odbc else { return words(&[0xa, 0, 1, 0, 0]) };
        if self.stmt.is_null() {
            return words(&[0xa, 0, 1, 0, 0]);
        }
        let r = unsafe { (o.fetch)(self.stmt) };
        if r == SQL_NO_DATA {
            return words(&[0xa, 0, 0x1cb2, self.row, 0]);
        }
        if !ok(r) {
            self.report(3, self.stmt);
            return words(&[0xa, 0, 1, self.row, 0]);
        }
        self.row += 1;
        let mut data = Vec::new();
        for (i, col) in self.cols.iter().enumerate() {
            let c = i as u16 + 1;
            let v: Option<Vec<u8>> = unsafe {
                match col.sql_type {
                    9 | 10 | 11 | 91 | 92 | 93 => {
                        // SQL_C_TYPE_TIMESTAMP: year, month, day, hour, minute, second, fraction
                        let mut ts = [0u16; 8];
                        let mut ind = 0isize;
                        (o.get_data)(self.stmt, c, 93, ts.as_mut_ptr() as *mut c_void, 16, &mut ind);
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
                    _ => {
                        let mut buf = vec![0u8; 4096];
                        let mut ind = 0isize;
                        (o.get_data)(self.stmt, c, 1, buf.as_mut_ptr() as *mut c_void, buf.len() as isize, &mut ind);
                        (ind != SQL_NULL_DATA).then(|| {
                            let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                            buf.truncate(n);
                            buf
                        })
                    }
                }
            };
            let v = v.unwrap_or_default();
            data.extend((v.len() as u16).to_le_bytes());
            data.extend(&v);
            if data.len() % 2 == 1 {
                data.push(0);
            }
        }
        let mut b = words(&[0xa, (r == 1) as u16, 0, self.row, data.len() as u16]);
        b.extend(data);
        b
    }

    fn exec(&mut self, text: &str) -> u16 {
        if self.odbc.is_none() || !self.statement() {
            return 1;
        }
        let o = self.odbc.as_ref().unwrap();
        let r = unsafe { (o.exec_direct)(self.stmt, text.as_ptr(), text.len() as i32) };
        if !ok(r) && r != SQL_NO_DATA {
            self.report(3, self.stmt);
            unsafe { (o.end_tran)(2, self.dbc, 1) };
            return 1;
        }
        unsafe { (o.end_tran)(2, self.dbc, 0) };
        0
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

/// The text of a request: +4 its length, +6 the characters.
fn text(rec: &[u8]) -> String {
    let n = u16::from_le_bytes([rec.get(4).copied().unwrap_or(0), rec.get(5).copied().unwrap_or(0)]) as usize;
    let t = rec.get(6..(6 + n).min(rec.len())).unwrap_or(&[]);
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
            4 => {
                let st = self.exec(&text(rec));
                words(&[4, st, st, 1])
            }
            5 => {
                let st = self.prepare(&text(rec));
                words(&[5, st, 0, st])
            }
            6 => self.query(&text(rec)),
            7 => words(&[7, 0, 0, 0, 0]),
            8 | 10 => self.fetch_row(),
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
        assert_eq!(s.receive(&textreq(4, "CREATE TABLE t (name VARCHAR(20), n INTEGER, d DATE)"), None)[0][2], 0);
        assert_eq!(s.receive(&textreq(4, "INSERT INTO t VALUES ('Xerox', 6085, '1997-11-11')"), None)[0][2], 0);
        let d = s.receive(&textreq(6, "SELECT name, n, d FROM t"), None);
        assert_eq!(&d[0][..10], &words(&[6, 3, 0, 0, 3])[..]);
        let row = &s.receive(&req(10, &[]), None)[0];
        assert_eq!(&row[..8], &words(&[0xa, 0, 0, 1])[..]);
        let data = &row[10..];
        assert_eq!(&data[2..7], b"Xerox");
        assert!(row.windows(9).any(|w| w == b"11-Nov-97"));
        let end = &s.receive(&req(10, &[]), None)[0];
        assert_eq!(&end[..6], &words(&[0xa, 0, 0x1cb2])[..]);
        s.receive(&req(2, &[]), None);
        let _ = std::fs::remove_file(db);
    }
}
