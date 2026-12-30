//! Minimal, dependency-free SQLite 3 database file writer/reader.
//!
//! Produces a standard SQLite 3 file (page size 4096, UTF-8, table B-trees with
//! interior/leaf pages and overflow chains) that can be opened by sqlite3,
//! Python's sqlite3, better-sqlite3, etc. Only the subset needed by PiGallery 2's
//! index is implemented: CREATE TABLE statements, INTEGER PRIMARY KEY rowids,
//! NULL / INTEGER / REAL / TEXT columns, no secondary indexes or triggers.

use crate::json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

pub const PAGE_SIZE: usize = 4096;
const USABLE: usize = PAGE_SIZE;
const MAX_LOCAL: usize = USABLE - 35; // table leaf pages
const MIN_LOCAL: usize = ((USABLE - 12) * 32 / 255) - 23;
const OVERFLOW_PAYLOAD: usize = USABLE - 4;

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
}

impl Cell {
    pub fn from_value(v: &Value) -> Self {
        match v {
            Value::Null => Cell::Null,
            Value::Bool(b) => Cell::Int(if *b { 1 } else { 0 }),
            Value::Num(n) => {
                let i = *n as i64;
                if (i as f64 - *n).abs() < 1e-9 && *n >= i64::MIN as f64 && *n < i64::MAX as f64 {
                    Cell::Int(i)
                } else {
                    Cell::Real(*n)
                }
            }
            Value::Str(s) => Cell::Text(s.clone()),
            Value::Arr(_) | Value::Obj(_) => Cell::Text(crate::json::stringify(v)),
        }
    }
    pub fn to_value(&self) -> Value {
        match self {
            Cell::Null => Value::Null,
            Cell::Int(i) => Value::from(*i),
            Cell::Real(f) => Value::from(*f),
            Cell::Text(s) => Value::Str(s.clone()),
        }
    }
    fn is_null(&self) -> bool {
        matches!(self, Cell::Null)
    }
    fn as_text(&self) -> Option<&str> {
        match self {
            Cell::Text(s) => Some(s),
            _ => None,
        }
    }
    fn as_i64(&self) -> i64 {
        match self {
            Cell::Int(i) => *i,
            Cell::Real(f) => *f as i64,
            Cell::Text(s) => s.parse::<i64>().unwrap_or(0),
            Cell::Null => 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Table {
    pub name: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Cell>>,
}

impl Table {
    pub fn new(name: &str, columns: &[&str]) -> Self {
        Table {
            name: name.to_string(),
            columns: columns.iter().map(|s| s.to_string()).collect(),
            rows: Vec::new(),
        }
    }
    pub fn push(&mut self, row: Vec<Cell>) {
        debug_assert_eq!(row.len(), self.columns.len());
        self.rows.push(row);
    }
    pub fn create_sql(&self) -> String {
        let mut cols = Vec::with_capacity(self.columns.len());
        for (i, c) in self.columns.iter().enumerate() {
            if i == 0 && c.eq_ignore_ascii_case("id") {
                cols.push(format!("\"{}\" INTEGER PRIMARY KEY", c));
            } else {
                cols.push(format!("\"{}\"", c));
            }
        }
        format!(
            "CREATE TABLE \"{}\" ({})",
            self.name,
            cols.join(", ")
        )
    }
}

// ---------- SQLite varint ----------

fn varint_len(v: u64) -> usize {
    if v & 0xff00000000000000 != 0 {
        return 9;
    }
    let mut n = 1;
    let mut x = v >> 7;
    while x != 0 {
        n += 1;
        x >>= 7;
    }
    n
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    if v & 0xff00000000000000 != 0 {
        let mut buf = [0u8; 9];
        for i in (0..8).rev() {
            buf[i] = ((v & 0x7f) as u8) | 0x80;
            v >>= 7;
        }
        buf[8] = v as u8;
        out.extend_from_slice(&buf);
    } else {
        let mut buf = [0u8; 9];
        let mut n = 0;
        loop {
            buf[n] = ((v & 0x7f) as u8) | 0x80;
            n += 1;
            v >>= 7;
            if v == 0 {
                break;
            }
        }
        buf[0] &= 0x7f;
        for i in 0..n {
            out.push(buf[n - 1 - i]);
        }
    }
}

fn put_varint_at(buf: &mut [u8], pos: &mut usize, v: u64) {
    let mut tmp = Vec::with_capacity(9);
    put_varint(&mut tmp, v);
    buf[*pos..*pos + tmp.len()].copy_from_slice(&tmp);
    *pos += tmp.len();
}

fn get_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut v: u64 = 0;
    for i in 0..9 {
        let b = *buf.get(*pos + i)?;
        if i == 8 {
            v = (v << 8) | b as u64;
            *pos += 9;
            return Some(v);
        }
        v = (v << 7) | (b & 0x7f) as u64;
        if b & 0x80 == 0 {
            *pos += i + 1;
            return Some(v);
        }
    }
    None
}

fn put_u16(out: &mut [u8], off: usize, v: u16) {
    out[off] = (v >> 8) as u8;
    out[off + 1] = v as u8;
}

fn get_u16(buf: &[u8], off: usize) -> Option<u16> {
    Some(((*buf.get(off)? as u16) << 8) | (*buf.get(off + 1)? as u16))
}

fn put_u32(out: &mut [u8], off: usize, v: u32) {
    out[off] = (v >> 24) as u8;
    out[off + 1] = (v >> 16) as u8;
    out[off + 2] = (v >> 8) as u8;
    out[off + 3] = v as u8;
}

fn get_u32(buf: &[u8], off: usize) -> Option<u32> {
    Some(
        ((*buf.get(off)? as u32) << 24)
            | ((*buf.get(off + 1)? as u32) << 16)
            | ((*buf.get(off + 2)? as u32) << 8)
            | (*buf.get(off + 3)? as u32),
    )
}

// ---------- Record encoding / decoding ----------

fn serial_type(cell: &Cell) -> u64 {
    match cell {
        Cell::Null => 0,
        Cell::Int(v) => {
            if *v == 0 {
                8
            } else if *v == 1 {
                9
            } else if (-128..=127).contains(v) {
                1
            } else if (-32768..=32767).contains(v) {
                2
            } else if (-8388608..=8388607).contains(v) {
                3
            } else if (-2147483648..=2147483647).contains(v) {
                4
            } else if (-140737488355328..=140737488355327).contains(v) {
                5
            } else {
                6
            }
        }
        Cell::Real(_) => 7,
        Cell::Text(s) => 13 + (s.len() as u64) * 2,
    }
}

fn encode_record(row: &[Cell]) -> Vec<u8> {
    let types: Vec<u64> = row.iter().map(serial_type).collect();
    let mut header_payload = Vec::new();
    for t in &types {
        put_varint(&mut header_payload, *t);
    }
    let mut hlen = 1 + header_payload.len();
    loop {
        let need = varint_len(hlen as u64) + header_payload.len();
        if hlen == need {
            break;
        }
        hlen = need;
    }
    let mut out = Vec::new();
    put_varint(&mut out, hlen as u64);
    out.extend_from_slice(&header_payload);
    for (cell, st) in row.iter().zip(types.iter()) {
        match (cell, st) {
            (Cell::Null, _) | (Cell::Int(0), 8) | (Cell::Int(1), 9) => {}
            (Cell::Int(v), 1) => out.push(*v as i8 as u8),
            (Cell::Int(v), 2) => out.extend_from_slice(&(*v as i16).to_be_bytes()),
            (Cell::Int(v), 3) => {
                let b = (*v as i32).to_be_bytes();
                out.extend_from_slice(&b[1..]);
            }
            (Cell::Int(v), 4) => out.extend_from_slice(&(*v as i32).to_be_bytes()),
            (Cell::Int(v), 5) => {
                let b = v.to_be_bytes();
                out.extend_from_slice(&b[2..]);
            }
            (Cell::Int(v), 6) => out.extend_from_slice(&v.to_be_bytes()),
            (Cell::Real(f), _) => out.extend_from_slice(&f.to_be_bytes()),
            (Cell::Text(s), _) => out.extend_from_slice(s.as_bytes()),
            _ => unreachable!("serial type does not match cell"),
        }
    }
    out
}

fn decode_record(payload: &[u8]) -> Option<Vec<Cell>> {
    let mut p = 0usize;
    let header_size = get_varint(payload, &mut p)? as usize;
    if header_size < p || header_size > payload.len() {
        return None;
    }
    let header_end = header_size;
    let mut types = Vec::new();
    while p < header_end {
        types.push(get_varint(payload, &mut p)?);
    }
    let mut body = header_end;
    let mut out = Vec::with_capacity(types.len());
    for st in types {
        let cell = match st {
            0 => Cell::Null,
            1 | 2 | 3 | 4 | 5 | 6 => {
                let n = match st { 1 => 1, 2 => 2, 3 => 3, 4 => 4, 5 => 6, _ => 8 };
                let bytes = payload.get(body..body + n)?;
                let mut b = [if bytes[0] & 0x80 != 0 { 0xff } else { 0 }; 8];
                b[8 - n..].copy_from_slice(bytes);
                body += n;
                Cell::Int(i64::from_be_bytes(b))
            }
            7 => {
                let bytes = payload.get(body..body + 8)?;
                let mut b = [0u8; 8];
                b.copy_from_slice(bytes);
                body += 8;
                Cell::Real(f64::from_be_bytes(b))
            }
            8 => Cell::Int(0),
            9 => Cell::Int(1),
            n if n >= 12 => {
                let len = ((n - 12) / 2) as usize;
                if n % 2 == 0 {
                    body += len; // BLOB: not used by our tables
                    Cell::Null
                } else {
                    let bytes = payload.get(body..body + len)?;
                    body += len;
                    Cell::Text(String::from_utf8_lossy(bytes).into_owned())
                }
            }
            _ => return None,
        };
        out.push(cell);
    }
    Some(out)
}

// ---------- Page builders ----------

struct CellData {
    rowid: i64,
    payload: Vec<u8>,
    local: usize,
    overflow_pages: Vec<Vec<u8>>,
}

fn make_cell_data(rowid: i64, payload: Vec<u8>) -> CellData {
    let len = payload.len();
    let (local, overflow_pages) = if len <= MAX_LOCAL {
        (len, Vec::new())
    } else {
        let mut local = MIN_LOCAL + ((len - MIN_LOCAL) % OVERFLOW_PAYLOAD);
        if local > MAX_LOCAL {
            local = MIN_LOCAL;
        }
        let mut rest = &payload[local..];
        let mut pages = Vec::new();
        while !rest.is_empty() {
            let take = rest.len().min(OVERFLOW_PAYLOAD);
            let mut pg = vec![0u8; PAGE_SIZE];
            put_u32(&mut pg, 0, 0); // next overflow page, patched later
            pg[4..4 + take].copy_from_slice(&rest[..take]);
            pages.push(pg);
            rest = &rest[take..];
        }
        (local, pages)
    };
    CellData { rowid, payload, local, overflow_pages }
}

fn cell_encoded_len(c: &CellData) -> usize {
    varint_len(c.payload.len() as u64)
        + varint_len(c.rowid as u64)
        + c.local
        + if c.overflow_pages.is_empty() { 0 } else { 4 }
}

fn build_leaf(header_off: usize, cells: &[CellData]) -> Vec<u8> {
    let mut page = vec![0u8; PAGE_SIZE];
    page[header_off] = 0x0d;
    put_u16(&mut page, header_off + 3, cells.len() as u16);
    let mut cursor = PAGE_SIZE;
    let mut ptr_off = header_off + 8;
    for c in cells {
        cursor -= cell_encoded_len(c);
        let mut p = cursor;
        put_varint_at(&mut page, &mut p, c.payload.len() as u64);
        put_varint_at(&mut page, &mut p, c.rowid as u64);
        let end = p + c.local;
        page[p..end].copy_from_slice(&c.payload[..c.local]);
        p = end;
        if !c.overflow_pages.is_empty() {
            // placeholder first overflow page number, patched by caller
            put_u32(&mut page, p, 0);
        }
        put_u16(&mut page, ptr_off, cursor as u16);
        ptr_off += 2;
    }
    put_u16(&mut page, header_off + 5, cursor as u16);
    page
}

fn int_page_capacity() -> usize {
    // Worst case: 13-byte interior cell (4-byte child + 9-byte varint rowid) + 2-byte cell pointer
    (PAGE_SIZE - 12) / 15
}

fn build_interior(children: &[(u32, i64)], rightmost: u32) -> Vec<u8> {
    let mut page = vec![0u8; PAGE_SIZE];
    page[0] = 0x05;
    put_u16(&mut page, 3, children.len() as u16);
    put_u32(&mut page, 8, rightmost);
    let mut cursor = PAGE_SIZE;
    let mut ptr_off = 12;
    for (child, key) in children {
        let cell_len = 4 + varint_len(*key as u64);
        cursor -= cell_len;
        let mut p = cursor;
        put_u32(&mut page, p, *child);
        p += 4;
        put_varint_at(&mut page, &mut p, *key as u64);
        put_u16(&mut page, ptr_off, cursor as u16);
        ptr_off += 2;
    }
    put_u16(&mut page, 5, cursor as u16);
    page
}

/// A SQLite 3 database file held in memory as 4096-byte pages.
#[derive(Clone, Debug)]
pub struct SqliteFile {
    pub pages: Vec<Vec<u8>>, // pages[0] is page 1
}

impl SqliteFile {
    pub fn new() -> Self {
        SqliteFile { pages: vec![vec![0u8; PAGE_SIZE]] }
    }

    fn alloc_page(&mut self, page: Vec<u8>) -> u32 {
        self.pages.push(page);
        self.pages.len() as u32
    }

    /// Adds a table and returns its root page number.
    pub fn add_table(&mut self, table: &Table) -> u32 {
        let mut cells: Vec<CellData> = Vec::with_capacity(table.rows.len());
        for (i, row) in table.rows.iter().enumerate() {
            let rowid = row.first().and_then(|c| match c {
                Cell::Int(v) if *v > 0 => Some(*v),
                _ => None,
            }).unwrap_or((i + 1) as i64);
            cells.push(make_cell_data(rowid, encode_record(row)));
        }
        if cells.is_empty() {
            let leaf = build_leaf(0, &[]);
            return self.alloc_page(leaf);
        }

        // Split cells into leaf pages, appending overflow pages as needed.
        let mut leaf_pages: Vec<(u32, i64)> = Vec::new();
        let mut group: Vec<CellData> = Vec::new();
        let mut used = 8usize; // leaf header
        for c in cells {
            let need = 2 + cell_encoded_len(&c);
            if !group.is_empty() && used + need > PAGE_SIZE {
                let max_rowid = group.last().unwrap().rowid;
                let mut page = build_leaf(0, &group);
                // Patch first overflow page pointers.
                let mut ptr_off = 8usize;
                let mut overflow_cursor = self.pages.len() as u32 + 1;
                for cell in &group {
                    let cell_off = get_u16(&page, ptr_off).unwrap() as usize;
                    let mut p = cell_off;
                    let _ = get_varint(&page, &mut p); // payload size
                    let _ = get_varint(&page, &mut p); // rowid
                    p += cell.local;
                    let n_ov = cell.overflow_pages.len();
                    if n_ov > 0 {
                        put_u32(&mut page, p, overflow_cursor);
                        for (j, ov) in cell.overflow_pages.iter().enumerate() {
                            let mut ov_page = ov.clone();
                            if j + 1 < n_ov {
                                put_u32(&mut ov_page, 0, overflow_cursor + 1);
                            }
                            self.alloc_page(ov_page);
                            overflow_cursor += 1;
                        }
                    }
                    ptr_off += 2;
                }
                let pg_no = self.alloc_page(page);
                leaf_pages.push((pg_no, max_rowid));
                group.clear();
                used = 8;
            }
            used += need;
            group.push(c);
        }
        if !group.is_empty() {
            let max_rowid = group.last().unwrap().rowid;
            let mut page = build_leaf(0, &group);
            let mut ptr_off = 8usize;
            let mut overflow_cursor = self.pages.len() as u32 + 1;
            for cell in &group {
                let cell_off = get_u16(&page, ptr_off).unwrap() as usize;
                let mut p = cell_off;
                let _ = get_varint(&page, &mut p);
                let _ = get_varint(&page, &mut p);
                p += cell.local;
                let n_ov = cell.overflow_pages.len();
                if n_ov > 0 {
                    put_u32(&mut page, p, overflow_cursor);
                    for (j, ov) in cell.overflow_pages.iter().enumerate() {
                        let mut ov_page = ov.clone();
                        if j + 1 < n_ov {
                            put_u32(&mut ov_page, 0, overflow_cursor + 1);
                        }
                        self.alloc_page(ov_page);
                        overflow_cursor += 1;
                    }
                }
                ptr_off += 2;
            }
            let pg_no = self.alloc_page(page);
            leaf_pages.push((pg_no, max_rowid));
        }

        // Build interior levels until a single root remains.
        // Each interior page holds at most `int_page_capacity()` cells plus one
        // rightmost child pointer, so it can cover capacity + 1 child subtrees.
        let mut level = leaf_pages;
        loop {
            if level.len() == 1 {
                return level[0].0;
            }
            let chunk = int_page_capacity() + 1;
            let mut next: Vec<(u32, i64)> = Vec::new();
            for part in level.chunks(chunk) {
                let children = &part[..part.len() - 1];
                let rightmost = part.last().unwrap().0;
                let page = build_interior(children, rightmost);
                let pg_no = self.alloc_page(page);
                next.push((pg_no, part.last().unwrap().1));
            }
            level = next;
        }
    }

    /// Finalizes page 1 (sqlite_master + database header) and writes the file.
    pub fn write_to(&self, path: &Path) -> io::Result<()> {
        let mut bytes = Vec::with_capacity(self.pages.len() * PAGE_SIZE);
        for p in &self.pages {
            bytes.extend_from_slice(p);
        }
        let tmp = path.with_extension("db.tmp");
        fs::write(&tmp, &bytes)?;
        fs::rename(&tmp, path)
    }

    /// Parses an existing SQLite 3 file written by this module (or any standard
    /// SQLite file with simple CREATE TABLE statements).
    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() < PAGE_SIZE || &data[..16] != b"SQLite format 3\0" {
            return None;
        }
        let ps = get_u16(data, 16)? as usize;
        let page_size = if ps == 1 { 65536 } else { ps };
        if page_size != PAGE_SIZE || data.len() % page_size != 0 {
            return None;
        }
        let mut pages = Vec::with_capacity(data.len() / page_size);
        for chunk in data.chunks_exact(page_size) {
            pages.push(chunk.to_vec());
        }
        let file = SqliteFile { pages };
        // Validate sqlite_master readability.
        file.btree_cells(1)?;
        Some(file)
    }

    fn btree_cells(&self, pg_no: u32) -> Option<Vec<(i64, Vec<u8>)>> {
        let page = self.pages.get(pg_no as usize - 1)?;
        let hdr = if pg_no == 1 { 100 } else { 0 };
        match *page.get(hdr)? {
            0x0d => {
                let n = get_u16(page, hdr + 3)? as usize;
                let mut out = Vec::with_capacity(n);
                for i in 0..n {
                    let off = get_u16(page, hdr + 8 + i * 2)? as usize;
                    let mut p = off;
                    let payload_len = get_varint(page, &mut p)? as usize;
                    let rowid = get_varint(page, &mut p)? as i64;
                    let payload = self.read_payload(page, p, payload_len, true)?;
                    out.push((rowid, payload));
                }
                Some(out)
            }
            0x05 => {
                let n = get_u16(page, hdr + 3)? as usize;
                let mut out = Vec::new();
                for i in 0..n {
                    let off = get_u16(page, hdr + 12 + i * 2)? as usize;
                    let child = get_u32(page, off)?;
                    out.extend(self.btree_cells(child)?);
                }
                let right = get_u32(page, hdr + 8)?;
                out.extend(self.btree_cells(right)?);
                Some(out)
            }
            _ => None,
        }
    }

    fn read_payload(&self, page: &[u8], local_off: usize, total: usize, is_leaf: bool) -> Option<Vec<u8>> {
        let max_local = if is_leaf { MAX_LOCAL } else { MAX_LOCAL - 4 };
        if total <= max_local {
            return Some(page.get(local_off..local_off + total)?.to_vec());
        }
        let mut local = MIN_LOCAL + ((total - MIN_LOCAL) % (USABLE - 4));
        if local > max_local {
            local = MIN_LOCAL;
        }
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(page.get(local_off..local_off + local)?);
        let mut next = get_u32(page, local_off + local)?;
        while out.len() < total {
            let ov = self.pages.get(next as usize - 1)?;
            let take = (total - out.len()).min(OVERFLOW_PAYLOAD);
            out.extend_from_slice(ov.get(4..4 + take)?);
            if out.len() < total {
                next = get_u32(ov, 0)?;
            }
        }
        Some(out)
    }

    /// Reads all table names, column names and rows from the database.
    pub fn tables(&self) -> BTreeMap<String, Table> {
        let mut result = BTreeMap::new();
        let master = match self.btree_cells(1) {
            Some(c) => c,
            None => return result,
        };
        let mut entries: Vec<(String, u32, String)> = Vec::new();
        for (_, payload) in master {
            let row = match decode_record(&payload) {
                Some(r) => r,
                None => continue,
            };
            if row.len() < 5 || row[0].as_text() != Some("table") {
                continue;
            }
            let name = match row[1].as_text() { Some(s) => s.to_string(), None => continue };
            if name.starts_with("sqlite_") {
                continue;
            }
            let root = row[3].as_i64() as u32;
            let sql = row[4].as_text().unwrap_or("").to_string();
            entries.push((name, root, sql));
        }
        for (name, root, sql) in entries {
            let columns = parse_create_columns(&sql);
            let mut table = Table { name: name.clone(), columns: columns.clone(), rows: Vec::new() };
            if let Some(cells) = self.btree_cells(root) {
                for (_, payload) in cells {
                    if let Some(row) = decode_record(&payload) {
                        table.rows.push(row);
                    }
                }
            }
            result.insert(name, table);
        }
        result
    }
}

fn parse_create_columns(sql: &str) -> Vec<String> {
    let mut cols = Vec::new();
    let start = match sql.find('(') { Some(i) => i + 1, None => return cols };
    let mut depth = 1usize;
    let mut part = String::new();
    for ch in sql[start..].chars() {
        match ch {
            '(' => { depth += 1; part.push(ch); }
            ')' => {
                depth -= 1;
                if depth == 0 {
                    push_col(&mut cols, &part);
                    break;
                }
                part.push(ch);
            }
            ',' if depth == 1 => {
                push_col(&mut cols, &part);
                part.clear();
            }
            _ => part.push(ch),
        }
    }
    cols
}

fn push_col(cols: &mut Vec<String>, part: &str) {
    let s = part.trim();
    if s.is_empty() { return; }
    let name = s
        .split(|c: char| c.is_whitespace() || c == '"' || c == '`' || c == '[')
        .find(|t| !t.is_empty());
    if let Some(n) = name {
        cols.push(n.trim_matches(|c| c == '"' || c == '`' || c == ']').to_string());
    }
}

/// Writes a complete SQLite 3 database from a set of tables.
pub fn write_tables(tables: &[Table], path: &Path) -> io::Result<()> {
    let mut file = SqliteFile::new();
    let mut master = Table::new("sqlite_master", &["type", "name", "tbl_name", "rootpage", "sql"]);
    for t in tables {
        let root = file.add_table(t);
        master.push(vec![
            Cell::Text("table".into()),
            Cell::Text(t.name.clone()),
            Cell::Text(t.name.clone()),
            Cell::Int(root as i64),
            Cell::Text(t.create_sql()),
        ]);
    }
    // Build sqlite_master last, but it must live on page 1. Move its content into page 1.
    let master_leaf = {
        let mut cells = Vec::new();
        for (i, row) in master.rows.iter().enumerate() {
            cells.push(make_cell_data((i + 1) as i64, encode_record(row)));
        }
        build_leaf(100, &cells)
    };
    file.pages[0] = master_leaf;
    let page_count = file.pages.len() as u32;
    let header = &mut file.pages[0];
    header[..16].copy_from_slice(b"SQLite format 3\0");
    put_u16(header, 16, PAGE_SIZE as u16);
    header[18] = 1; // write version
    header[19] = 1; // read version
    header[20] = 0; // reserved space
    header[21] = 64; // max embedded payload fraction
    header[22] = 32; // min embedded payload fraction
    header[23] = 32; // leaf payload fraction
    put_u32(header, 24, 1); // file change counter
    put_u32(header, 28, page_count); // database size in pages
    put_u32(header, 40, 1); // schema cookie
    put_u32(header, 44, 4); // schema format number
    put_u32(header, 48, 0); // default page cache size
    put_u32(header, 52, 0); // largest root btree page
    put_u32(header, 56, 1); // text encoding: UTF-8
    put_u32(header, 60, 0); // user version
    put_u32(header, 64, 0); // incremental vacuum mode
    put_u32(header, 68, 0); // application id
    put_u32(header, 92, 1); // version-valid-for
    put_u32(header, 96, 3040000); // SQLite version number
    file.write_to(path)
}

/// Reads tables from a SQLite 3 file.
pub fn read_tables(path: &Path) -> io::Result<Option<BTreeMap<String, Table>>> {
    let data = fs::read(path)?;
    Ok(SqliteFile::from_bytes(&data).map(|f| f.tables()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_roundtrip() {
        for v in [0u64, 1, 127, 128, 16383, 16384, 1 << 40, u64::MAX] {
            let mut b = Vec::new();
            put_varint(&mut b, v);
            let mut p = 0;
            assert_eq!(get_varint(&b, &mut p), Some(v));
            assert_eq!(p, b.len());
        }
    }

    #[test]
    fn record_roundtrip() {
        let row = vec![
            Cell::Int(42),
            Cell::Null,
            Cell::Text("相册视频".into()),
            Cell::Real(3.14159),
            Cell::Int(-9876543210),
            Cell::Int(0),
            Cell::Int(1),
        ];
        let rec = encode_record(&row);
        assert_eq!(decode_record(&rec), Some(row));
    }

    #[test]
    fn multi_page_sqlite_file() {
        let mut t = Table::new("media", &["id", "name", "note"]);
        for i in 1..=600 {
            t.push(vec![
                Cell::Int(i),
                Cell::Text(format!("IMG_{:05}.jpg", i)),
                Cell::Text("x".repeat(60)),
            ]);
        }
        let mut big = Table::new("blobs", &["id", "payload"]);
        big.push(vec![Cell::Int(1), Cell::Text("A".repeat(12000))]);
        let dir = std::env::temp_dir().join("pg2_sqlite_unit_test");
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("test.db");
        write_tables(&[t, big], &path).unwrap();
        let tables = read_tables(&path).unwrap().unwrap();
        assert_eq!(tables["media"].rows.len(), 600);
        assert_eq!(tables["media"].rows[0][1], Cell::Text("IMG_00001.jpg".into()));
        assert_eq!(tables["media"].rows[599][0], Cell::Int(600));
        assert_eq!(tables["blobs"].rows[0][1], Cell::Text("A".repeat(12000)));
        assert!(tables["media"].columns.contains(&"name".to_string()));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn large_btree_inner_pages() {
        let mut t = Table::new("media", &["id", "name", "note"]);
        for i in 1..=6000 {
            t.push(vec![
                Cell::Int(i),
                Cell::Text(format!("IMG_{:05}.jpg", i)),
                Cell::Text("y".repeat(180)),
            ]);
        }
        let path = std::env::temp_dir().join("pg2_sqlite_large_test.db");
        write_tables(&[t], &path).unwrap();
        let tables = read_tables(&path).unwrap().unwrap();
        assert_eq!(tables["media"].rows.len(), 6000);
        assert_eq!(tables["media"].rows[0][0], Cell::Int(1));
        assert_eq!(tables["media"].rows[5999][0], Cell::Int(6000));
    }
}
