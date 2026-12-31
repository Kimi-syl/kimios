//! Build a .tdpack from an unpacked upstream image/ tree and print the
//! trim accounting. Usage: make_pack <image_dir> <out.tdpack>
use kimios_tinydroid::{BootPack, PackClass};
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 { eprintln!("usage: make_pack <image_dir> <out.tdpack>"); std::process::exit(2); }
    let dir = std::path::Path::new(&args[1]);
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).expect("read image dir") {
            let p = e.expect("entry").path();
            if p.is_dir() { stack.push(p); } else {
                let rel = p.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/");
                files.push((rel, std::fs::read(&p).expect("read file")));
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let bytes = BootPack::build(&files);
    std::fs::write(&args[2], &bytes).expect("write pack");
    let pack = BootPack::open(bytes).expect("reopen pack");
    let s = pack.stats();
    println!("entries={} pack_bytes={} essential={} optional={} base_bytes={} fits_base_cap={}",
        s.entries, s.pack_bytes, s.essential_bytes, s.optional_bytes, s.base_bytes, s.fits_base_cap());
    let mut opt: Vec<_> = pack.entries.iter().filter(|e| e.class == PackClass::Optional).collect();
    opt.sort_by_key(|e| std::cmp::Reverse(e.len));
    for e in opt.iter().take(10) { println!("optional {} {}", e.len, e.path); }
    pack.boot_image().expect("pack boot image validates");
    println!("boot_image=ok (essential only)");
}
