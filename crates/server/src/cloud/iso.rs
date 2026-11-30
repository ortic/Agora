//! A minimal ISO 9660 image: one root folder with a few files, labelled `CIDATA`. That is what
//! cloud-init's NoCloud data source looks for, so a stock cloud image configures itself from
//! it on its first boot. Agora writes one at every start of an environment, with the runner
//! program on it, so the runner in the VM is always the server's own version.
//!
//! Names are written as they are given (Linux shows them as written, lower case, without the
//! `;1` version), without Rock Ridge or Joliet: cloud-init's files need nothing more.

use std::io::Write;

const SECTOR: usize = 2048;

/// Writes the image. Files are `(name, content)`; names should be lower case.
pub fn write(out: &mut impl Write, label: &str, files: &[(&str, &[u8])]) -> std::io::Result<()> {
    let mut files: Vec<(&str, &[u8])> = files.to_vec();
    files.sort_by(|a, b| a.0.cmp(b.0));
    // layout: 16 system sectors, the primary descriptor, the terminator, both path tables,
    // the root folder, then the files
    let root_records: usize = 34 + 34 + files.iter().map(|(n, _)| record_len(&iso_name(n))).sum::<usize>();
    let root_sectors = root_records.div_ceil(SECTOR).max(1);
    let (l_table, m_table, root) = (18u32, 19u32, 20u32);
    let mut next = root + root_sectors as u32;
    let mut extents = Vec::new();
    for (_, data) in &files {
        extents.push(next);
        next += data.len().div_ceil(SECTOR).max(1) as u32;
    }
    let total = next;

    let root_size = (root_sectors * SECTOR) as u32;
    let mut root_dir = Vec::with_capacity(root_sectors * SECTOR);
    root_dir.extend(record(root, root_size, true, &[0]));
    root_dir.extend(record(root, root_size, true, &[1]));
    for ((name, data), extent) in files.iter().zip(&extents) {
        let rec = record(*extent, data.len() as u32, false, iso_name(name).as_bytes());
        // a record never crosses a sector boundary
        let used = root_dir.len() % SECTOR;
        if used + rec.len() > SECTOR {
            root_dir.resize(root_dir.len() + SECTOR - used, 0);
        }
        root_dir.extend(rec);
    }
    root_dir.resize(root_sectors * SECTOR, 0);

    // path table: the root only
    let path_table = |big: bool| {
        let mut t = vec![1u8, 0];
        t.extend(if big { root.to_be_bytes() } else { root.to_le_bytes() });
        t.extend(if big { 1u16.to_be_bytes() } else { 1u16.to_le_bytes() });
        t.extend([0, 0]);
        t
    };
    let table_len = path_table(false).len() as u32;

    let mut pvd = vec![0u8; SECTOR];
    pvd[0] = 1;
    pvd[1..6].copy_from_slice(b"CD001");
    pvd[6] = 1;
    put_str(&mut pvd[8..40], "LINUX");
    put_str(&mut pvd[40..72], &label.to_ascii_uppercase());
    both32(&mut pvd[80..88], total);
    both16(&mut pvd[120..124], 1);
    both16(&mut pvd[124..128], 1);
    both16(&mut pvd[128..132], SECTOR as u16);
    both32(&mut pvd[132..140], table_len);
    pvd[140..144].copy_from_slice(&l_table.to_le_bytes());
    pvd[148..152].copy_from_slice(&m_table.to_be_bytes());
    pvd[156..190].copy_from_slice(&record(root, root_size, true, &[0]));
    for range in [190..318, 318..446, 446..574, 574..702, 702..739, 739..776, 776..813] {
        put_str(&mut pvd[range], "");
    }
    for at in [813, 830, 847, 864] {
        pvd[at..at + 16].copy_from_slice(b"0000000000000000");
        pvd[at + 16] = 0;
    }
    pvd[881] = 1;

    let mut term = vec![0u8; SECTOR];
    term[0] = 255;
    term[1..6].copy_from_slice(b"CD001");
    term[6] = 1;

    out.write_all(&vec![0u8; 16 * SECTOR])?;
    out.write_all(&pvd)?;
    out.write_all(&term)?;
    for big in [false, true] {
        let mut t = path_table(big);
        t.resize(SECTOR, 0);
        out.write_all(&t)?;
    }
    out.write_all(&root_dir)?;
    for (_, data) in &files {
        out.write_all(data)?;
        let pad = data.len().div_ceil(SECTOR).max(1) * SECTOR - data.len();
        out.write_all(&vec![0u8; pad])?;
    }
    Ok(())
}

/// `user-data` → `USER-DATA;1` (Linux lists it as `user-data`).
fn iso_name(name: &str) -> String {
    format!("{};1", name.to_ascii_uppercase())
}

fn record_len(name: &str) -> usize {
    let n = 33 + name.len();
    n + n % 2
}

fn record(extent: u32, size: u32, dir: bool, name: &[u8]) -> Vec<u8> {
    let len = 33 + name.len() + (33 + name.len()) % 2;
    let mut r = vec![0u8; len];
    r[0] = len as u8;
    both32(&mut r[2..10], extent);
    both32(&mut r[10..18], size);
    // 2000-01-01 00:00 UTC
    r[18..25].copy_from_slice(&[100, 1, 1, 0, 0, 0, 0]);
    r[25] = if dir { 2 } else { 0 };
    both16(&mut r[28..32], 1);
    r[32] = name.len() as u8;
    r[33..33 + name.len()].copy_from_slice(name);
    r
}

fn both32(b: &mut [u8], v: u32) {
    b[..4].copy_from_slice(&v.to_le_bytes());
    b[4..8].copy_from_slice(&v.to_be_bytes());
}

fn both16(b: &mut [u8], v: u16) {
    b[..2].copy_from_slice(&v.to_le_bytes());
    b[2..4].copy_from_slice(&v.to_be_bytes());
}

fn put_str(b: &mut [u8], s: &str) {
    b.fill(b' ');
    let n = s.len().min(b.len());
    b[..n].copy_from_slice(&s.as_bytes()[..n]);
}

#[cfg(test)]
mod tests {
    #[test]
    fn layout() {
        let mut out = Vec::new();
        let big = vec![7u8; 5000];
        super::write(&mut out, "cidata", &[("user-data", b"#cloud-config\n"), ("meta-data", b"instance-id: x\n"), ("runner", &big)]).unwrap();
        assert_eq!(out.len() % 2048, 0);
        assert_eq!(&out[16 * 2048 + 1..16 * 2048 + 6], b"CD001");
        assert_eq!(&out[16 * 2048 + 40..16 * 2048 + 46], b"CIDATA");
        let total = u32::from_le_bytes(out[16 * 2048 + 80..16 * 2048 + 84].try_into().unwrap()) as usize;
        assert_eq!(total * 2048, out.len());
        // files in name order after the root folder (sector 20): meta-data, runner (3 sectors), user-data
        assert_eq!(&out[21 * 2048..21 * 2048 + 15], b"instance-id: x\n");
        assert_eq!(out[22 * 2048], 7);
        assert_eq!(&out[25 * 2048..25 * 2048 + 14], b"#cloud-config\n");
    }
}
