// SPDX-License-Identifier: GPL-3.0-or-later
// Command registry, ported verbatim from Siril 0.99.11 src/core/command_list.h
// so that `help` output and argument-count diagnostics match exactly.

pub struct CommandInfo {
    pub name: &'static str,
    pub nbarg: usize,
    pub usage: &'static str,
    pub scriptable: bool,
}

pub static COMMANDS: &[CommandInfo] = &[
    CommandInfo { name: "addmax", nbarg: 1, usage: "addmax filename", scriptable: false },
    CommandInfo { name: "asinh", nbarg: 1, usage: "asinh stretch", scriptable: true },
    CommandInfo { name: "bg", nbarg: 0, usage: "bg", scriptable: true },
    CommandInfo { name: "bgnoise", nbarg: 0, usage: "bgnoise", scriptable: true },
    CommandInfo { name: "boxselect", nbarg: 0, usage: "boxselect [x y width height]", scriptable: false },
    CommandInfo { name: "cd", nbarg: 1, usage: "cd directory", scriptable: true },
    CommandInfo { name: "cdg", nbarg: 0, usage: "cdg", scriptable: true },
    CommandInfo { name: "clahe", nbarg: 2, usage: "clahe cliplimit tileSize", scriptable: true },
    CommandInfo { name: "clear", nbarg: 0, usage: "clear", scriptable: false },
    CommandInfo { name: "clearstar", nbarg: 0, usage: "clearstar", scriptable: false },
    CommandInfo { name: "close", nbarg: 0, usage: "close", scriptable: true },
    CommandInfo { name: "convert", nbarg: 1, usage: "convert basename [-debayer] [-fitseq] [-start=index] [-out=]", scriptable: true },
    CommandInfo { name: "convertraw", nbarg: 1, usage: "convertraw basename [-debayer] [-fitseq] [-start=index] [-out=]", scriptable: true },
    CommandInfo { name: "cosme", nbarg: 1, usage: "cosme [filename].lst", scriptable: true },
    CommandInfo { name: "cosme_cfa", nbarg: 1, usage: "cosme_cfa [filename].lst", scriptable: true },
    CommandInfo { name: "crop", nbarg: 0, usage: "crop [x y width height]", scriptable: true },
    CommandInfo { name: "ddp", nbarg: 3, usage: "ddp level coef sigma", scriptable: false },
    CommandInfo { name: "entropy", nbarg: 0, usage: "entropy", scriptable: true },
    CommandInfo { name: "exit", nbarg: 0, usage: "exit", scriptable: true },
    CommandInfo { name: "extract", nbarg: 1, usage: "extract NbPlans", scriptable: true },
    CommandInfo { name: "extract_Ha", nbarg: 0, usage: "extract_Ha", scriptable: true },
    CommandInfo { name: "extract_Green", nbarg: 0, usage: "extract_Green", scriptable: true },
    CommandInfo { name: "extract_HaOIII", nbarg: 0, usage: "extract_HaOIII", scriptable: true },
    CommandInfo { name: "fdiv", nbarg: 2, usage: "fdiv filename scalar", scriptable: true },
    CommandInfo { name: "fftd", nbarg: 2, usage: "fftd modulus phase", scriptable: true },
    CommandInfo { name: "ffti", nbarg: 2, usage: "ffti modulus phase", scriptable: true },
    CommandInfo { name: "fill", nbarg: 1, usage: "fill value [x y width height]", scriptable: true },
    CommandInfo { name: "fill2", nbarg: 1, usage: "fill2 value [x y width height]", scriptable: true },
    CommandInfo { name: "find_cosme", nbarg: 2, usage: "find_cosme cold_sigma hot_sigma", scriptable: true },
    CommandInfo { name: "find_cosme_cfa", nbarg: 2, usage: "find_cosme_cfa cold_sigma hot_sigma", scriptable: true },
    CommandInfo { name: "find_hot", nbarg: 3, usage: "find_hot filename cold_sigma hot_sigma", scriptable: true },
    CommandInfo { name: "findstar", nbarg: 0, usage: "findstar", scriptable: false },
    CommandInfo { name: "fix_xtrans", nbarg: 0, usage: "fix_xtrans", scriptable: true },
    CommandInfo { name: "fixbanding", nbarg: 2, usage: "fixbanding amount sigma", scriptable: true },
    CommandInfo { name: "fmedian", nbarg: 2, usage: "fmedian ksize modulation", scriptable: true },
    CommandInfo { name: "fmul", nbarg: 1, usage: "fmul scalar", scriptable: true },
    CommandInfo { name: "gauss", nbarg: 1, usage: "gauss sigma", scriptable: true },
    CommandInfo { name: "grey_flat", nbarg: 0, usage: "grey_flat", scriptable: true },
    CommandInfo { name: "help", nbarg: 0, usage: "help", scriptable: false },
    CommandInfo { name: "histo", nbarg: 1, usage: "histo channel (channel=0, 1, 2 with 0: red, 1: green, 2: blue)", scriptable: true },
    CommandInfo { name: "iadd", nbarg: 1, usage: "iadd filename", scriptable: true },
    CommandInfo { name: "idiv", nbarg: 1, usage: "idiv filename", scriptable: true },
    CommandInfo { name: "imul", nbarg: 1, usage: "imul filename", scriptable: true },
    CommandInfo { name: "isub", nbarg: 1, usage: "isub filename", scriptable: true },
    CommandInfo { name: "linear_match", nbarg: 2, usage: "linear_match reference low high", scriptable: true },
    CommandInfo { name: "link", nbarg: 1, usage: "link basename [-start=index] [-out=]", scriptable: true },
    CommandInfo { name: "load", nbarg: 1, usage: "load filename.[ext]", scriptable: true },
    CommandInfo { name: "log", nbarg: 0, usage: "log", scriptable: true },
    CommandInfo { name: "ls", nbarg: 0, usage: "ls", scriptable: false },
    CommandInfo { name: "merge", nbarg: 3, usage: "merge sequence1 sequence2 [sequence3 ...] output_sequence", scriptable: true },
    CommandInfo { name: "mirrorx", nbarg: 0, usage: "mirrorx", scriptable: true },
    CommandInfo { name: "mirrory", nbarg: 0, usage: "mirrory", scriptable: true },
    CommandInfo { name: "mtf", nbarg: 3, usage: "mtf low mid high", scriptable: true },
    CommandInfo { name: "neg", nbarg: 0, usage: "neg", scriptable: true },
    CommandInfo { name: "new", nbarg: 3, usage: "new width height nb_channel", scriptable: false },
    CommandInfo { name: "nozero", nbarg: 1, usage: "nozero level (replaces null values by level)", scriptable: true },
    CommandInfo { name: "offset", nbarg: 1, usage: "offset value", scriptable: true },
    CommandInfo { name: "preprocess", nbarg: 1, usage: "preprocess sequencename [-bias=filename] [-dark=filename] [-flat=filename] [-cfa] [-debayer] [-flip] [-equalize_cfa] [-opt] [-prefix=]", scriptable: true },
    CommandInfo { name: "psf", nbarg: 0, usage: "psf", scriptable: false },
    CommandInfo { name: "register", nbarg: 1, usage: "register sequence [-norot] [-drizzle] [-prefix=] [-minpairs=] [-transf=] [-layer=]", scriptable: true },
    CommandInfo { name: "reloadscripts", nbarg: 0, usage: "reloadscripts", scriptable: false },
    CommandInfo { name: "requires", nbarg: 1, usage: "requires", scriptable: true },
    CommandInfo { name: "resample", nbarg: 1, usage: "resample factor", scriptable: true },
    CommandInfo { name: "rgradient", nbarg: 4, usage: "rgradient xc yc dR dalpha", scriptable: true },
    CommandInfo { name: "rl", nbarg: 3, usage: "rl sigma corner_radius_boost iterations", scriptable: true },
    CommandInfo { name: "rmgreen", nbarg: 1, usage: "rmgreen type", scriptable: true },
    CommandInfo { name: "rotate", nbarg: 1, usage: "rotate degree [-nocrop]", scriptable: true },
    CommandInfo { name: "rotatePi", nbarg: 0, usage: "rotatePi", scriptable: true },
    CommandInfo { name: "satu", nbarg: 1, usage: "satu coeff", scriptable: true },
    CommandInfo { name: "save", nbarg: 1, usage: "save filename", scriptable: true },
    CommandInfo { name: "savebmp", nbarg: 1, usage: "savebmp filename", scriptable: true },
    CommandInfo { name: "savejpg", nbarg: 1, usage: "savejpg filename [quality]", scriptable: true },
    CommandInfo { name: "savepng", nbarg: 1, usage: "savepng filename", scriptable: true },
    CommandInfo { name: "savepnm", nbarg: 1, usage: "savepnm filename", scriptable: true },
    CommandInfo { name: "savetif", nbarg: 1, usage: "savetif filename", scriptable: true },
    CommandInfo { name: "savetif32", nbarg: 1, usage: "savetif32 filename", scriptable: true },
    CommandInfo { name: "savetif8", nbarg: 1, usage: "savetif8 filename", scriptable: true },
    CommandInfo { name: "select", nbarg: 2, usage: "select from to", scriptable: false },
    CommandInfo { name: "seqextract_Ha", nbarg: 1, usage: "seqextract_Ha sequencename [-prefix=]", scriptable: true },
    CommandInfo { name: "seqextract_Green", nbarg: 1, usage: "seqextract_Green sequencename [-prefix=]", scriptable: true },
    CommandInfo { name: "seqextract_HaOIII", nbarg: 1, usage: "seqextract_HaOIII sequencename", scriptable: true },
    CommandInfo { name: "seqcosme", nbarg: 2, usage: "cosme sequencename [filename].lst [-prefix=]", scriptable: true },
    CommandInfo { name: "seqcosme_cfa", nbarg: 2, usage: "cosme sequencename [filename].lst [-prefix=]", scriptable: true },
    CommandInfo { name: "seqcrop", nbarg: 5, usage: "seqcrop sequencename x y width height [-prefix=]", scriptable: true },
    CommandInfo { name: "seqfind_cosme", nbarg: 3, usage: "seqfind_cosme sequencename cold_sigma hot_sigma [-prefix=]", scriptable: true },
    CommandInfo { name: "seqfind_cosme_cfa", nbarg: 3, usage: "seqfind_cosme_cfa sequencename cold_sigma hot_sigma [-prefix=]", scriptable: true },
    CommandInfo { name: "seqmtf", nbarg: 4, usage: "seqmtf sequencename low mid high [-prefix=]", scriptable: true },
    CommandInfo { name: "seqpsf", nbarg: 0, usage: "seqpsf", scriptable: false },
    CommandInfo { name: "seqsplit_cfa", nbarg: 1, usage: "seqsplit_cfa sequencename [-prefix=]", scriptable: true },
    CommandInfo { name: "seqstat", nbarg: 2, usage: "seqstat sequencename output [option]", scriptable: true },
    CommandInfo { name: "seqsubsky", nbarg: 2, usage: "seqsubsky sequencename degree [-prefix=]", scriptable: true },
    CommandInfo { name: "set16bits", nbarg: 0, usage: "set16bits", scriptable: true },
    CommandInfo { name: "set32bits", nbarg: 0, usage: "set32bits", scriptable: true },
    CommandInfo { name: "setcompress", nbarg: 1, usage: "setcompress 0/1 [-type=] [q] [hscale_factor]", scriptable: true },
    CommandInfo { name: "setcpu", nbarg: 1, usage: "setcpu number", scriptable: true },
    CommandInfo { name: "setext", nbarg: 1, usage: "setext extension", scriptable: true },
    CommandInfo { name: "setfindstar", nbarg: 2, usage: "setfindstar sigma roundness", scriptable: true },
    CommandInfo { name: "setmag", nbarg: 1, usage: "setmag magnitude", scriptable: false },
    CommandInfo { name: "setmagseq", nbarg: 1, usage: "setmagseq magnitude", scriptable: false },
    CommandInfo { name: "setmem", nbarg: 1, usage: "setmem ratio", scriptable: true },
    CommandInfo { name: "setref", nbarg: 2, usage: "setref sequencename image_number", scriptable: true },
    CommandInfo { name: "split", nbarg: 3, usage: "split R G B", scriptable: true },
    CommandInfo { name: "split_cfa", nbarg: 0, usage: "split_cfa", scriptable: true },
    CommandInfo { name: "stack", nbarg: 1, usage: "stack sequencename [type] [rejection type] [sigma low] [sigma high] [-nonorm, norm=] [-output_norm] [-out=result_filename] [-filter-fwhm=value[%]] [-filter-wfwhm=value[%]] [-filter-round=value[%]] [-filter-quality=value[%]] [-filter-incl[uded]] [-weighted]", scriptable: true },
    CommandInfo { name: "stackall", nbarg: 0, usage: "stackall [type] [rejection type] [sigma low] [sigma high] [-nonorm, norm=] [-output_norm] [-filter-fwhm=value[%]] [-filter-wfwhm=value[%]] [-filter-round=value[%]] [-filter-quality=value[%]] [-filter-incl[uded]] [-weighted]", scriptable: true },
    CommandInfo { name: "stat", nbarg: 0, usage: "stat", scriptable: true },
    CommandInfo { name: "subsky", nbarg: 1, usage: "subsky degree", scriptable: true },
    CommandInfo { name: "threshlo", nbarg: 1, usage: "threshlo level", scriptable: true },
    CommandInfo { name: "threshhi", nbarg: 1, usage: "threshi level", scriptable: true },
    CommandInfo { name: "thresh", nbarg: 2, usage: "thresh lo hi", scriptable: true },
    CommandInfo { name: "tilt", nbarg: 0, usage: "tilt [clear]", scriptable: false },
    CommandInfo { name: "unselect", nbarg: 2, usage: "unselect from to", scriptable: false },
    CommandInfo { name: "unsetmag", nbarg: 0, usage: "unsetmag", scriptable: false },
    CommandInfo { name: "unsetmagseq", nbarg: 0, usage: "unsetmagseq", scriptable: false },
    CommandInfo { name: "unsharp", nbarg: 2, usage: "unsharp sigma multi", scriptable: true },
    CommandInfo { name: "visu", nbarg: 2, usage: "visu low high", scriptable: false },
    CommandInfo { name: "wavelet", nbarg: 1, usage: "wavelet nbr_plan type", scriptable: true },
    CommandInfo { name: "wrecons", nbarg: 2, usage: "wrecons c1 c2 c3 ...", scriptable: true },
];

pub fn find(name: &str) -> Option<&'static CommandInfo> {
    COMMANDS.iter().find(|c| c.name.eq_ignore_ascii_case(name))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileType {
    /// A single image that is not a FITS file.
    Other,
    Fits,
    Sequence,
}

/// `get_type_for_extension()` from io/conversion.c, restricted to the formats
/// this port can read.
pub fn file_type_for_extension(extension: &str) -> Option<FileType> {
    let extension = extension.to_ascii_lowercase();
    match extension.as_str() {
        "fit" | "fits" | "fts" | "fz" => Some(FileType::Fits),
        "ser" => Some(FileType::Sequence),
        "bmp" | "jpg" | "jpeg" | "heic" | "heif" | "tif" | "tiff" | "png" | "pnm" | "ppm"
        | "pgm" | "pic" => Some(FileType::Other),
        _ if is_raw_extension(&extension) => Some(FileType::Other),
        _ => None,
    }
}

fn is_raw_extension(extension: &str) -> bool {
    matches!(
        extension,
        "cr2" | "cr3" | "crw" | "nef" | "nrw" | "arw" | "srf" | "sr2" | "raf" | "rw2" | "orf"
            | "dng" | "pef" | "x3f" | "3fr" | "erf" | "mef" | "mos" | "mrw" | "raw" | "rwl"
            | "kdc" | "dcr" | "srw" | "bay" | "mdl" | "pxn" | "iiq" | "cxi" | "gpr"
    )
}

pub fn is_fits_extension(extension: &str) -> bool {
    matches!(extension.to_ascii_lowercase().as_str(), "fit" | "fits" | "fts" | "fz")
}
