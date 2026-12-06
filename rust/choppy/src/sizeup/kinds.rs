//! File kinds: every extension Size up knows goes into one of a few groups (videos, music, pictures...), each with
//! its color in the rings and the kinds list. Anything else is "Other".

use crate::sys::gfx::Argb;

pub struct Kind {
    pub name: &'static str,
    pub color: Argb,
    exts: &'static [&'static str],
}

pub const KINDS: [Kind; 10] = [
    Kind {
        name: "Videos",
        color: 0xFFE8708A,
        exts: &[
            "mp4", "mkv", "avi", "mov", "wmv", "flv", "webm", "m4v", "mpg", "mpeg", "ts", "m2ts", "mts", "3gp", "vob", "ogv",
            "rm", "rmvb", "divx", "f4v", "asf", "m2v", "mxf", "dv", "braw", "r3d", "insv", "lrv",
        ],
    },
    Kind {
        name: "Music",
        color: 0xFFF29A5A,
        exts: &[
            "mp3", "flac", "wav", "m4a", "aac", "ogg", "wma", "opus", "aiff", "aif", "alac", "ape", "mid", "midi", "mka", "dsf",
            "dff", "wv", "m4b", "ac3", "dts", "amr",
        ],
    },
    Kind {
        name: "Pictures",
        color: 0xFFF2C46D,
        exts: &[
            "jpg", "jpeg", "png", "gif", "bmp", "tif", "tiff", "webp", "heic", "heif", "raw", "cr2", "cr3", "nef", "arw", "dng",
            "orf", "rw2", "raf", "srw", "pef", "psd", "psb", "ico", "svg", "avif", "jxl", "xcf", "ai", "eps", "kra", "exr",
            "hdr", "tga", "dds", "jfif",
        ],
    },
    Kind {
        name: "Documents",
        color: 0xFF5AC8FA,
        exts: &[
            "pdf", "doc", "docx", "docm", "xls", "xlsx", "xlsm", "xlsb", "ppt", "pptx", "odt", "ods", "odp", "rtf", "txt", "md",
            "csv", "epub", "mobi", "azw", "azw3", "one", "pub", "vsd", "vsdx", "xps", "oxps", "djvu", "tex", "pages", "numbers",
            "key", "msg", "eml", "pst", "ost", "mbox", "chm",
        ],
    },
    Kind {
        name: "Archives",
        color: 0xFFC4A7FF,
        exts: &[
            "zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "tbz2", "xz", "txz", "zst", "lz4", "lzma", "lz", "arj", "z", "cpio",
            "001", "002", "r00", "r01", "zipx", "sitx",
        ],
    },
    Kind {
        name: "Programs",
        color: 0xFF4CC38A,
        exts: &[
            "exe", "dll", "msi", "msp", "msix", "msixbundle", "appx", "appxbundle", "ocx", "cpl", "scr", "com", "jar", "apk",
            "xapk", "aab", "efi", "node", "winmd", "pyd", "so", "dylib", "drv",
        ],
    },
    Kind {
        name: "Code",
        color: 0xFF6FD6C6,
        exts: &[
            "c", "h", "cc", "cpp", "cxx", "hpp", "hxx", "inl", "cs", "csproj", "sln", "rs", "py", "pyc", "pyi", "js", "mjs",
            "cjs", "jsx", "tsx", "java", "class", "kt", "kts", "go", "rb", "php", "html", "htm", "css", "scss", "sass", "less",
            "vue", "svelte", "json", "xml", "yaml", "yml", "toml", "ini", "cfg", "conf", "ps1", "psm1", "psd1", "bat", "cmd",
            "sh", "bash", "sql", "lua", "swift", "m", "mm", "pl", "r", "vb", "vbs", "ipynb", "lock", "map", "pdb", "obj", "o",
            "lib", "a", "pch", "ilk", "idb", "ipch", "rlib", "rmeta", "d", "wasm", "gradle", "dart", "scala", "zig", "nim",
            "asm", "s", "f90", "jl", "ex", "exs", "erl", "hs", "clj", "groovy", "cmake", "mk", "props", "targets", "resx",
            "xaml", "nupkg", "whl", "gem", "crate",
        ],
    },
    Kind {
        name: "Disk images",
        color: 0xFF8C9EFF,
        exts: &[
            "iso", "img", "vhd", "vhdx", "avhdx", "vmdk", "vdi", "qcow2", "qcow", "wim", "swm", "esd", "dmg", "ova", "ovf",
            "nrg", "mdf", "mds", "bin", "cue", "vmem", "vmsn", "vmss", "nvram", "hds", "pvm", "xva", "gho", "tib", "mrimg",
            "vbk", "vib",
        ],
    },
    Kind {
        name: "System and data",
        color: 0xFF8FA0B5,
        exts: &[
            "sys", "dat", "log", "tmp", "temp", "etl", "evtx", "evt", "pf", "db", "db3", "sqlite", "sqlite3", "ldf", "ndf",
            "cab", "bak", "old", "cache", "dmp", "mdmp", "hdmp", "mui", "cat", "manifest", "edb", "chk", "jrs", "blf", "regtrans-ms",
            "pak", "pck", "vpk", "bundle", "assets", "resource", "ress", "ucas", "utoc", "dbf", "mdb", "accdb", "ldb", "frm",
            "ibd", "myd", "myi", "idx", "ind", "jfm", "wal", "shm", "journal", "crdownload", "part", "partial", "download",
            "torrent", "lnk", "url", "ttf", "otf", "ttc", "woff", "woff2", "fon", "nls", "tlb", "mum", "p7s", "sdb", "xbf", "pri",
            "vhdpmem",
        ],
    },
    Kind { name: "Other", color: 0xFF5D6570, exts: &[] },
];

/// "Other": no extension, or one Size up doesn't know.
pub const OTHER: u8 = (KINDS.len() - 1) as u8;

/// The kind of an extension (lowercase, without the dot).
pub fn kind_of(ext: &str) -> u8 {
    if ext.is_empty() {
        return OTHER;
    }
    for (i, k) in KINDS.iter().enumerate() {
        if k.exts.contains(&ext) {
            return i as u8;
        }
    }
    OTHER
}

/// The kind of each extension id of a tree, worked out once per extension as the scan finds new ones.
#[derive(Default)]
pub struct KindMap(Vec<u8>);

impl KindMap {
    /// Makes sure every extension id of `exts` has its kind.
    pub fn update(&mut self, exts: &[crate::wstr::WString]) {
        while self.0.len() < exts.len() {
            let e = exts[self.0.len()].to_string_lossy();
            self.0.push(kind_of(&e));
        }
    }

    pub fn of(&self, ext: u16) -> u8 {
        self.0.get(ext as usize).copied().unwrap_or(OTHER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds() {
        assert_eq!(KINDS[kind_of("mkv") as usize].name, "Videos");
        assert_eq!(KINDS[kind_of("flac") as usize].name, "Music");
        assert_eq!(KINDS[kind_of("heic") as usize].name, "Pictures");
        assert_eq!(KINDS[kind_of("docx") as usize].name, "Documents");
        assert_eq!(KINDS[kind_of("7z") as usize].name, "Archives");
        assert_eq!(KINDS[kind_of("dll") as usize].name, "Programs");
        assert_eq!(KINDS[kind_of("rs") as usize].name, "Code");
        assert_eq!(KINDS[kind_of("vhdx") as usize].name, "Disk images");
        assert_eq!(KINDS[kind_of("etl") as usize].name, "System and data");
        assert_eq!(kind_of("whatever"), OTHER);
        assert_eq!(kind_of(""), OTHER);
        // no extension is in two kinds (the first would win)
        let mut seen = std::collections::HashMap::new();
        for (i, k) in KINDS.iter().enumerate() {
            for e in k.exts {
                if let Some(j) = seen.insert(*e, i) {
                    assert_eq!(j, i, "{e} is in {} and {}", KINDS[j].name, k.name);
                }
            }
        }
    }
}
