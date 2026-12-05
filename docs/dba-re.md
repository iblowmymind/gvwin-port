# DBA.EXE ("Database Access Server") — reverse-engineering notes

DBA.EXE (GVWin 2.2 CD, 16-bit NE, 27 KB code; `[AutoRun] CommandLineDatabaseAccess=DBA.EXE`,
commented out in the default GVWIN.INI) gives GlobalView's database access through ODBC 1.x/2.x
(ODBC.DLL). Addresses are offsets in its code segment 1.

## Connections
* Accepts **stream server 0x70** (0x46ee: StrAccept(0x70, &handle)). Each connection gets a
  0x31c-byte context (GlobalAlloc): +0 its handle, +0x2fa/+0x2fb flags, +0x2fc stream handle,
  +0x300 I/O state (1 sending, 2 receiving, 4 record complete), +0x306/+0x308 send position /
  end, +0x30a end-of-record flag, +0x30e/+0x310 receive position / end, +0x312 next context,
  +0x316/+0x318 a 0x7fff-byte buffer.
* receive (0x4c2c): StrGet(handle, buffer + pos, end - pos, flags 2, &info); result 1 → more
  data (pos += n, continue through a posted 0x2858 message), 8 → record complete, 7 → closed.
* send (0x4d54): StrPut(handle, buffer + pos, end - pos, endRecord, &n), continued the same way.

## Requests (dispatch 0x4a48, jump table 0x4b99)
The command is the 16-bit value in bytes 2-3 of the record, high byte first: byte 3 bits
0-6 and byte 2 (byte 3 bit 7 is kept as a flag at +0x2fb).

| cmd | handler | ODBC calls | meaning |
|---|---|---|---|
| 1 | 0x34c2 | SQLAllocEnv, SQLAllocConnect, SQLSetConnectOption, SQLDriverConnect, SQLGetInfo | connect |
| 2 | 0x38ba | SQLFreeStmt, SQLDisconnect, SQLFreeConnect, SQLFreeEnv | disconnect |
| 3 | 0x4f22 | (StrDelete) | end the connection |
| 4 | 0x3ade | SQLAllocStmt, SQLSetConnectOption, SQLExecDirect, SQLTransact | execute a statement |
| 5 | 0x3cf6 | SQLAllocStmt, SQLSetConnectOption, SQLPrepare, SQLBindParameter | prepare with parameters |
| 6 | 0x18bc | SQLAllocStmt, SQLTables / SQLExecDirect, SQLNumResultCols, SQLDescribeCol | query: tables or a SELECT, describe the result columns |
| 7 | 0x2068 | SQLBindCol | bind the result columns |
| 8 | 0x2526 | SQLFetch | fetch rows |
| 9 | 0x26e0 | SQLFreeStmt | close the query |
| 10 | 0x2812 | SQLFetch | fetch (second form) |
| 11 | 0x422c | SQLExecute | execute the prepared statement |

Errors go through 0x2c2e (SQLError, SQLTransact rollback, GMESSAGE texts).
Dates and times are converted with the formats in the data segment ("11-Nov-11 00:00:00").

## Records
Little-endian words. A request: +0 its length (DBA writes a NUL there to end the text that
follows), +2 the command, +4 the command's data. A plain reply is 6 bytes {0, status, 0}
(status 0 = done, 1 = failed) sent with 0x4bb6 (length in context +0x304).

### 1 connect (0x34c2)
+4: the ODBC connection string (NUL-terminated by the record length), copied to the context.
SQLAllocEnv, SQLAllocConnect, SQLDriverConnect(hdbc, hwnd, string, length, completed string
→ context +0x210 (0x1ff bytes), &length → +0x10, SQL_DRIVER_COMPLETE), SQLSetConnectOption
(SQL_AUTOCOMMIT 102, on), SQLGetInfo 0x10 (database name → +0x212, 0x7f), 0x11 (DBMS name →
+0x292, 0x3f), 0x12 (DBMS version → +0x2d2, 0xf). Reply {0, status, 0}; errors also through
0x2c2e.

### 6 query (0x18bc)
+4: the length of the statement text, +6: the text (NUL-terminated). The texts
"SELECT table_name FROM cat", "SELECT TABLES" and "select tables" (DS:0x10, 0x2b, 0x39) list
the tables instead: SQLTables(hstmt, ..., "'TABLE','SYSTEM TABLE'"). Otherwise SQLAllocStmt
(once per connection, context +0x2e4) and SQLExecDirect(hstmt, text, SQL_NTS). Then
SQLNumResultCols and, for each column, SQLDescribeCol(hstmt, n, name → DS:0x880 (DS:[0x60]
bytes), &namelen → col+0xc, &sqltype → col+2, &precision (32-bit) → col+8, &scale → col+6,
&nullable → col+4) into a table of 0x1c-byte column records (GlobalAlloc, context +0x2e8,
count +0x2f0); col+0 = the GlobalView field type for the SQL type (0x2dde).
Reply: from +0xa, for each column: {type, precision (at most 0x3fff), name length} words and
the name (0xac0); +0 = 6, the record length in context +0x304 (0xa without columns), sent with
0x4bb6.

### Field types (0x2dde, by SQL type)
| GlobalView type | SQL types |
|---|---|
| 111 (text) | CHAR, VARCHAR, LONGVARCHAR, BINARY, VARBINARY, LONGVARBINARY, BIGINT, others |
| 1 | NUMERIC |
| 3 (integer) | DECIMAL, INTEGER, SMALLINT, TINYINT |
| 6 | REAL |
| 7 | FLOAT, DOUBLE |
| 8 | TIME |
| 9 | DATE, TIMESTAMP |

### 7 bind (0x2068), 8 start (0x2526), 10 next value (0x2812), 9 close (0x26e0)
* 7: {column count (+0x2ee), then a display length per column}. Each column gets a buffer
  (col+0x12 handle, col+0x18 pointer) of col+0x14 bytes (6 for DATE / TIME, 16 for TIMESTAMP,
  else from the precision) and SQLBindCol with the length / indicator at col+0xe. Reply
  {7, 0, 0, error (no columns), count}.
* 8: {row limit} (+0x2f6). SQLFetch of the first row: none (100) frees the columns; an
  error is reported. Rows sent (+0x2f4) and the column (+0x2f2) start at 0. Reply {8, warning,
  error, row found}.
* 10: one column value per request. When every column of the row was sent: the row limit
  reached (rows == limit - 1) ends with {0xa, warning, 0x1cb2, rows}; else SQLFetch the next
  row (no more: {0xa, warning, 0x1cb2, rows} and the columns freed; error: {0xa, warning, 1,
  0}). A value: {0xa, warning, 0, 1, length} then the value (length 0 for NULL), by SQL type
  (table 0x2ba6, type + 1): DATE / TIME / TIMESTAMP as text (0x2ee0); CHAR, VARCHAR and
  LONGVARCHAR through the ANSI -> XCCS table 0xac0 at their bound length; binary types copied
  (col+0x14 bytes); everything else as its text (strcpy, the NUL not sent).
* The column descriptions of command 6 are {type, precision, name length} and the name, not
  padded: the name goes through 0xac0 too; its length word becomes the converted length but
  the next column follows the original length.
* 0xac0 is the same ANSI -> XCCS table as PCFILACC's (src/hostsvc/xccs.rs): accented letters
  as an accent byte and the letter, ß 0xfb, æ 0xf1, ÷ 0xb8, Æ 0xe1, a few symbols as
  character-set shifts (0xff 0xef nn 0xff 0x00); it stops at a NUL.

### 4 execute (0x3ade), 5 prepare (0x3cf6)
* 4: {autocommit, commit flag, text length, text} (the text at +10). SQLSetConnectOption
  (SQL_AUTOCOMMIT, +4), SQLExecDirect(text, SQL_NTS). A return other than SQL_SUCCESS is
  committed (SQLTransact) when the flag is 1, else reported (1: warning, else error). Reply
  {4, warning, error, 1}. GlobalView closes a session with `COMMIT WORK`, flag 1.
* 5: {-, parameter count (+0x2ee), text length, text, parameter records from +0xc + length}.

### Dates and times (0x2ee0)
DATE `DD-Mon-YY` (%02d day, English month abbreviation, %02d year), TIME `HH:MM:SS`,
TIMESTAMP `DD-Mon-YY HH:MM:SS`; anything else "Unknown date/time format".
(Correction to the row table: CHAR, VARCHAR and LONGVARCHAR are copied with their bound length,
the other non-date types as NUL-terminated strings.)

### Other replies
5 prepare {5, status, -, status} (parameters bound with SQLBindParameter); 9 close {9, status,
status, 1}; 11 execute prepared {0xb, status, status, status}; 2 disconnect {0x4d2, 0, 0, 0}.
GlobalView sends the connection string as `DSN=<Database Name>;` (with the logon name and
password when given): the icon's Database Name is an ODBC data source name.

### Reply headers (exact)
* 6 query: {6, column count, warning (SQL_SUCCESS_WITH_INFO), error, column count} then the
  columns; length 10 + columns (10 on error).
* 10 value: {0xa, warning, status (0 value, 1 error, 0x1cb2 no more rows), row field, value
  length} then one column's value; length 10 + value.

## Port
`src/hostsvc/dba.rs` serves 0x70 with ODBC 3 entry points of the host's driver manager,
loaded when GlobalView connects (odbc32.dll; libodbc.so.2 / libiodbc). The connection string
is passed to SQLDriverConnect without prompting (no driver dialogs); errors DBA showed in a
message box are printed. Values are read as text (SQL_C_CHAR; character columns through the
ANSI -> XCCS table), binary as bytes, dates and times as SQL_C_TYPE_TIMESTAMP, formatted as DBA
did. Checked from GlobalView with SQLite through unixODBC: a Database Access icon (Database
Name = the DSN) connects, Retrieve Data lists the tables and columns, Start retrieves the rows
into a table document, Close commits and disconnects. Not yet decoded: the parameter records of
command 5 (the port prepares the statement without parameters).
