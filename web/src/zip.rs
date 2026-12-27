//! A `.zip` of small files, stored as they are: what several fixed tracks are downloaded as.

use flate2::Crc;

/// The archive of `files`, each a name, with `/` between folders, and its bytes.
///
/// # Panics
///
/// With 4 GiB of files, or 65536 of them: the format's plain form ends there.
pub fn stored(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut directory = Vec::new();
    for (name, bytes) in files {
        let mut crc = Crc::new();
        crc.update(bytes);
        let at = small(out.len());
        let mut entry = Vec::new();
        // Version 2.0 to read it, names in UTF-8, stored, 1 January 1980.
        put16(&mut entry, &[20, 1 << 11, 0, 0, 0x21]);
        put32(
            &mut entry,
            &[crc.sum(), small(bytes.len()), small(bytes.len())],
        );
        put16(&mut entry, &[tiny(name.len()), 0]);

        put32(&mut out, &[0x0403_4b50]);
        out.extend(&entry);
        out.extend(name.as_bytes());
        out.extend(bytes);

        put32(&mut directory, &[0x0201_4b50]);
        put16(&mut directory, &[20]);
        directory.extend(&entry);
        put16(&mut directory, &[0, 0, 0]);
        put32(&mut directory, &[0, at]);
        directory.extend(name.as_bytes());
    }
    let (at, many) = (small(out.len()), tiny(files.len()));
    out.extend(&directory);
    put32(&mut out, &[0x0605_4b50]);
    put16(&mut out, &[0, 0, many, many]);
    put32(&mut out, &[small(directory.len()), at]);
    put16(&mut out, &[0]);
    out
}

fn small(n: usize) -> u32 {
    u32::try_from(n).expect("under 4 GiB")
}

fn tiny(n: usize) -> u16 {
    u16::try_from(n).expect("under 65536")
}

fn put16(out: &mut Vec<u8>, values: &[u16]) {
    out.extend(values.iter().flat_map(|v| v.to_le_bytes()));
}

fn put32(out: &mut Vec<u8>, values: &[u32]) {
    out.extend(values.iter().flat_map(|v| v.to_le_bytes()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_reads_the_archive_back() {
        let files = [
            ("Show/E01.ass".to_string(), b"one\n".to_vec()),
            ("Show/Café.srt".to_string(), vec![0; 300]),
            ("empty".to_string(), Vec::new()),
        ];
        let path = std::env::temp_dir().join(format!("subcheck-zip-{}.zip", std::process::id()));
        std::fs::write(&path, stored(&files)).unwrap();
        let script = "import sys, zipfile\n\
                      z = zipfile.ZipFile(sys.argv[1])\n\
                      assert z.testzip() is None\n\
                      for i in z.infolist(): print(i.filename, i.file_size)";
        let ran = std::process::Command::new("python3")
            .args(["-X", "utf8", "-I", "-c", script])
            .arg(&path)
            .output()
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(
            ran.status.success(),
            "{}",
            String::from_utf8_lossy(&ran.stderr)
        );
        assert_eq!(
            String::from_utf8(ran.stdout).unwrap(),
            "Show/E01.ass 4\nShow/Café.srt 300\nempty 0\n"
        );
    }
}
