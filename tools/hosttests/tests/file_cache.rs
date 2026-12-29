//! What was read from a disk, kept in memory (src/fs/file_cache.rs), through
//! the disk as the file systems use it. The cache is everyone's, and its size
//! is looked at here, so this is one test in a program of its own.

use hosttests::fs::block;

/// A disk that says what it was asked to read. Sector n holds n, and how
/// often it was written.
struct Told {
    data: Vec<u8>,
    reads: std::sync::Arc<std::sync::Mutex<Vec<(u64, usize)>>>,
    broken: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl block::Transport for Told {
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> bool {
        self.reads.lock().unwrap().push((lba, buf.len() / 512));
        let at = lba as usize * 512;
        buf.copy_from_slice(&self.data[at..at + buf.len()]);
        !self.broken.load(std::sync::atomic::Ordering::Relaxed)
    }
    fn write(&mut self, lba: u64, buf: &[u8]) -> bool {
        let at = lba as usize * 512;
        self.data[at..at + buf.len()].copy_from_slice(buf);
        true
    }
    fn flush(&mut self) -> bool {
        true
    }
}

#[test]
fn reads_come_from_memory_the_second_time() {
    use hosttests::fs::file_cache;
    use hosttests::mm::memory::FREE;
    use std::sync::atomic::Ordering::Relaxed;
    const SECTORS: u64 = 200_000;
    let make = |salt: u8| {
        let data: Vec<u8> = (0..SECTORS).flat_map(|n| std::iter::repeat_n(n.to_le_bytes(), 64).flatten().map(move |b| b ^ salt)).collect();
        let (reads, broken) = (std::sync::Arc::default(), std::sync::Arc::default());
        let told = Told { data: data.clone(), reads: std::sync::Arc::clone(&reads), broken: std::sync::Arc::clone(&broken) };
        let disk = block::Disk::new(Box::new(told), "t".into(), SECTORS);
        disk.set_install_window(true); // as the installer writes: anywhere
        (disk, data, reads, broken)
    };
    let (disk, mut data, reads, broken) = make(0);
    let (other, other_data, _, _) = make(0xA5);
    let get = |d: &block::Disk, data: &[u8], lba: u64, n: usize| {
        let mut b = vec![0; n * 512];
        assert!(d.read(lba, &mut b));
        assert!(b == data[lba as usize * 512..][..n * 512], "sectors {lba} +{n}");
    };
    let asked = || std::mem::take(&mut *reads.lock().unwrap());

    // Pages of the disk and those read don't start at the same places.
    get(&disk, &data, 1003, 129);
    assert_eq!(asked(), [(1003, 129)]);
    get(&disk, &data, 1003, 129);
    get(&disk, &data, 1010, 7);
    assert_eq!(asked(), []);
    // The same place on another disk is another place.
    get(&other, &other_data, 1003, 129);
    // One sector more isn't here, though its page is.
    get(&disk, &data, 1002, 130);
    assert_eq!(asked(), [(1002, 130)]);

    // What is written is what's read, and comes from the disk again.
    for (lba, n) in [(1050u64, 1usize), (1003, 129), (1100, 70)] {
        data[lba as usize * 512..][..n * 512].fill(lba as u8);
        assert!(disk.write(lba, &data[lba as usize * 512..][..n * 512]));
        get(&disk, &data, 1003, 129);
        get(&disk, &data, 1000, 300);
    }
    data[1008 * 512..][..512].fill(77);
    assert!(disk.write_through(1008, &data[1008 * 512..][..512]));
    asked();
    get(&disk, &data, 1008, 1);
    assert_eq!(asked(), [(1008, 1)]);
    // And its neighbours stayed.
    get(&disk, &data, 1009, 100);
    assert_eq!(asked(), []);

    // A stick that may have been elsewhere, and a disk that fails.
    disk.reread(0, SECTORS);
    get(&disk, &data, 1009, 100);
    assert_eq!(asked(), [(1009, 100)]);
    broken.store(true, Relaxed);
    assert!(!disk.read(5000, &mut [0; 512]));
    broken.store(false, Relaxed);
    asked();
    get(&disk, &data, 1009, 100);
    assert_eq!(asked(), [(1009, 100)]);

    // A large file at once isn't kept.
    get(&disk, &data, 10_000, 2049);
    asked();
    get(&disk, &data, 10_000, 2049);
    assert_eq!(asked(), [(10_000, 2049)]);

    // Never more than the limit; and what is used all the time stays.
    assert_eq!(file_cache::limit(), 1 << 14);
    for lba in (20_000..SECTORS - 128).step_by(128) {
        get(&disk, &data, lba, 128);
        get(&disk, &data, 1009, 100);
        assert!(file_cache::kept() <= file_cache::limit());
    }
    assert_eq!(file_cache::kept(), file_cache::limit());
    asked();
    get(&disk, &data, 1009, 100);
    get(&disk, &data, SECTORS - 200, 100);
    assert_eq!(asked(), []);

    // Programs take the memory: it's given back, and none is taken.
    let took = FREE.swap(100, Relaxed) - 100;
    file_cache::tick();
    assert_eq!(file_cache::kept(), 100);
    assert_eq!(FREE.load(Relaxed), 1 << 14);
    get(&disk, &data, 30_000, 1000);
    get(&disk, &data, 30_000, 1000);
    assert_eq!(file_cache::kept(), 100);
    assert!(file_cache::give_back(usize::MAX));
    assert!(!file_cache::give_back(1));
    assert_eq!(file_cache::kept(), 0);
    FREE.fetch_add(took, Relaxed);
    assert_eq!(FREE.load(Relaxed), 1 << 18);
}
