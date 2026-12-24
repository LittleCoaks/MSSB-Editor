//! `mssbtool editor <command>`: the commands of the editor's Python CLI
//! (`zzzzdat/cli.py`). The output matches the Python lines, so scripts that
//! read it keep working. `app` and `serve` are not here: the desktop app is
//! its own binary.

use std::io::Write;
use std::path::PathBuf;

use anyhow::Result;
use clap::Subcommand;
use serde_json::Value;

use mssb_core::anim_import::Ask;
use mssb_core::gltf::py_repr;

mod assets;
mod music;
mod read;
mod source;
mod write;

/// The editor's commands.
#[derive(Subcommand)]
pub enum EditorCmd {
    /// Re-run the unreferenced-file analysis (twins, animation sources) on the index.
    Annotate,
    /// (Re)build this game's asset index by scanning its executables.
    Index {
        /// Skip decode verification (faster, noisier)
        #[arg(long)]
        no_verify: bool,
        /// Skip content classification
        #[arg(long)]
        no_classify: bool,
        /// Skip the AdGCForm and brute-force gap scans
        #[arg(long)]
        no_scan: bool,
    },
    /// Build this game's thumbnail cache now (the app does it in the background).
    Thumbs {
        #[arg(long)]
        force: bool,
    },
    /// List entries.
    List {
        /// Only this kind
        #[arg(long)]
        kind: Option<String>,
        /// dol, game, menus or debug
        #[arg(long)]
        module: Option<String>,
        /// Substring of symbol/name
        #[arg(long)]
        grep: Option<String>,
        /// Include the aaaa.dat REL entries
        #[arg(long)]
        all: bool,
    },
    /// Details for one entry.
    Info {
        entry: String,
        #[arg(long, default_value_t = 40)]
        max_textures: usize,
    },
    /// Hex dump of an entry's (decompressed) contents.
    Hexdump {
        entry: String,
        #[arg(long, value_parser = parse_int0, default_value = "0")]
        offset: u64,
        #[arg(long, value_parser = parse_int0, default_value = "0x100")]
        length: u64,
        /// Dump the on-disc bytes instead
        #[arg(long)]
        raw: bool,
    },
    /// Extract one or more entries.
    Extract {
        #[arg(required = true)]
        entries: Vec<String>,
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Write the compressed on-disc bytes
        #[arg(long)]
        raw: bool,
        /// Also decode textures to PNG
        #[arg(long)]
        png: bool,
        /// Also decode audio to WAV
        #[arg(long)]
        wav: bool,
        /// Also export models
        #[arg(long, value_parser = ["glb", "obj", "dae", "both", "all"])]
        model: Option<String>,
        /// Also write a MusyX group as a SoundFont bank
        #[arg(long)]
        sf2: bool,
    },
    /// Extract every indexed entry.
    ExtractAll {
        #[arg(short, long)]
        out: Option<PathBuf>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        raw: bool,
        #[arg(long)]
        png: bool,
        #[arg(long)]
        wav: bool,
        #[arg(long, value_parser = ["glb", "obj", "dae", "both", "all"])]
        model: Option<String>,
        #[arg(long)]
        sf2: bool,
        /// Skip entries larger than this
        #[arg(long, value_parser = parse_int0, default_value = "0x40000000")]
        max_size: u64,
    },
    /// Export an entry's models (glTF binary, COLLADA and/or OBJ+MTL+PNG).
    Model {
        entry: String,
        #[arg(long, value_parser = ["glb", "obj", "dae", "both", "all"], default_value = "glb")]
        format: String,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Export a MusyX group as a SoundFont 2 bank (.sf2).
    Soundfont {
        entry: String,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Decode an entry's audio to WAV (disc .adp music or DSP streams).
    Wav {
        entry: String,
        /// Stream index (default: all)
        #[arg(short = 'n')]
        n: Option<usize>,
        /// Only the first N seconds
        #[arg(long)]
        seconds: Option<f64>,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Decode an entry's textures to PNG files.
    Textures {
        entry: String,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Show or set the game (an .iso/.gcm or an extracted folder).
    Game { path: Option<PathBuf> },
    /// Show where this build of the game keeps its descriptor tables.
    Tables,
    /// Extract the game's files from the ISO into a Dolphin-style folder (needed for editing).
    Dump {
        /// Destination (default: '<iso name> (extracted)' beside the ISO)
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Only paths starting with this, e.g. snd/
        #[arg(long)]
        only: Option<String>,
    },
    /// Write the extracted game, with your edits, as an ISO.
    MakeIso { out: PathBuf },
    /// Custom music: list, install, restore, export tracks (from MSSB-Custom-Music).
    Music {
        /// Game folder with snd/my_snd_h, for this command only
        #[arg(long)]
        root: Option<PathBuf>,
        #[command(subcommand)]
        cmd: MusicCmd,
    },
    /// Replace an entry's contents with a file (compressed as needed, descriptors repointed).
    Replace { entry: String, file: PathBuf },
    /// Replace one texture of an entry with a PNG (same size/format, resized if needed).
    ReplaceTexture {
        entry: String,
        /// Texture number as shown by `info`
        texture: i64,
        png: PathBuf,
    },
    /// Replace one model of an entry with a glTF file (.glb) made from its export.
    ReplaceModel {
        entry: String,
        /// Section of the model as shown by `info`
        section: usize,
        glb: PathBuf,
    },
    /// Replace one animation with that of a glTF file (.glb) made from the model's export.
    ReplaceAnimation {
        /// The file with the model whose skeleton moves
        entry: String,
        /// Section of that model as shown by `info`
        section: usize,
        /// The animation file, with a section after a colon when it is part of a file: 93 or 120:4
        bank: String,
        /// The animation's name in the export
        name: String,
        glb: PathBuf,
        /// Allow another length. Parts of the game wait for an animation to end.
        #[arg(long)]
        other_length: bool,
    },
    /// Replace what the ball and the players meet in a stadium with a glTF file (.glb), whose
    /// materials are named after the surfaces.
    ReplaceCollision { entry: String, glb: PathBuf },
    /// Export what the ball and the players meet in a stadium as a glTF file (.glb).
    Collision { entry: String, out: PathBuf },
    /// List the 54 character slots and their clone state.
    Characters,
    /// Make a slot play as another character (DOL tables; files copied unless --share).
    CloneCharacter {
        /// Source slot 0..53
        source: usize,
        /// Target slot 0..53
        target: usize,
        /// Point at the source files instead of copying them
        #[arg(long)]
        share: bool,
    },
    /// Undo a character clone.
    RestoreCharacter { target: usize },
    /// Undo a replacement.
    RestoreEntry { entry: String },
    /// List replaced entries.
    Modified,
    /// Print the archive layout and coverage.
    Layout,
    /// Refresh index/assets_<ID>.txt from mssb-dtk's asset lists.
    UpdateAssetList {
        /// A mssb-dtk checkout (default: download from GitHub)
        src: Option<PathBuf>,
    },
    /// Rebuild index/source_<ID>.json (where each data symbol is defined and used) from a mssb-dtk checkout.
    UpdateSourceIndex {
        /// A mssb-dtk checkout
        folder: PathBuf,
    },
}

#[derive(Subcommand)]
pub enum MusicCmd {
    /// Every stock track and custom slot with its status.
    List,
    /// Show the game root in use.
    Root,
    /// Encode an audio file and install it as a track.
    Install {
        audio: PathBuf,
        /// e.g. mario_01_h.adp or custom_01_h.adp
        #[arg(long)]
        track: String,
    },
    /// Put the original track back.
    Restore {
        #[arg(long)]
        track: String,
    },
    /// Decode a track from the dump to WAV.
    Export {
        #[arg(long)]
        track: String,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
}

/// Runs one editor command.
pub fn run(cmd: EditorCmd) -> Result<()> {
    match cmd {
        EditorCmd::Annotate => write::annotate(),
        EditorCmd::Index {
            no_verify,
            no_classify,
            no_scan,
        } => write::index(!no_verify, !no_classify, !no_scan),
        EditorCmd::Thumbs { force } => write::thumbs(force),
        EditorCmd::List {
            kind,
            module,
            grep,
            all,
        } => read::list(kind, module, grep, all),
        EditorCmd::Info {
            entry,
            max_textures,
        } => read::info(&entry, max_textures),
        EditorCmd::Hexdump {
            entry,
            offset,
            length,
            raw,
        } => read::hexdump(&entry, offset, length, raw),
        EditorCmd::Extract {
            entries,
            out,
            raw,
            png,
            wav,
            model,
            sf2,
        } => read::extract(&entries, out, raw, png, wav, model, sf2),
        EditorCmd::ExtractAll {
            out,
            kind,
            raw,
            png,
            wav,
            model,
            sf2,
            max_size,
        } => read::extract_all(out, kind, raw, png, wav, model, sf2, max_size),
        EditorCmd::Model { entry, format, out } => read::model(&entry, &format, out),
        EditorCmd::Soundfont { entry, out } => read::soundfont(&entry, out),
        EditorCmd::Wav {
            entry,
            n,
            seconds,
            out,
        } => read::wav(&entry, n, seconds, out),
        EditorCmd::Textures { entry, out } => read::textures(&entry, out),
        EditorCmd::Game { path } => read::game(path),
        EditorCmd::Tables => read::tables(),
        EditorCmd::Dump { out, only } => write::dump(out, only),
        EditorCmd::MakeIso { out } => write::make_iso(&out),
        EditorCmd::Music { root, cmd } => music::run(root, cmd),
        EditorCmd::Replace { entry, file } => write::replace(&entry, &file),
        EditorCmd::ReplaceTexture {
            entry,
            texture,
            png,
        } => write::replace_texture(&entry, texture, &png),
        EditorCmd::ReplaceModel {
            entry,
            section,
            glb,
        } => write::replace_model(&entry, section, &glb),
        EditorCmd::ReplaceAnimation {
            entry,
            section,
            bank,
            name,
            glb,
            other_length,
        } => {
            let ask = Ask {
                model: section,
                bank: &bank,
                name: &name,
                other_length,
            };
            write::replace_animation(&entry, &ask, &glb)
        }
        EditorCmd::ReplaceCollision { entry, glb } => write::replace_collision(&entry, &glb),
        EditorCmd::Collision { entry, out } => write::collision(&entry, &out),
        EditorCmd::Characters => read::characters(),
        EditorCmd::CloneCharacter {
            source,
            target,
            share,
        } => write::clone_character(source, target, !share),
        EditorCmd::RestoreCharacter { target } => write::restore_character(target),
        EditorCmd::RestoreEntry { entry } => write::restore_entry(&entry),
        EditorCmd::Modified => read::modified(),
        EditorCmd::Layout => read::layout(),
        EditorCmd::UpdateAssetList { src } => assets::update_asset_list(src),
        EditorCmd::UpdateSourceIndex { folder } => source::update_source_index(folder),
    }
}

// ----------------------------------------------------------------- helpers --

/// Python's `int(s, 0)`: a sign, a `0x`/`0o`/`0b` prefix or decimal digits,
/// with `_` allowed between digits. Negative values are refused.
fn parse_int0(s: &str) -> Result<u64, String> {
    let t = s.trim();
    let (radix, digits) = if let Some(r) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        (16, r)
    } else if let Some(r) = t.strip_prefix("0o").or_else(|| t.strip_prefix("0O")) {
        (8, r)
    } else if let Some(r) = t.strip_prefix("0b").or_else(|| t.strip_prefix("0B")) {
        (2, r)
    } else {
        if t.len() > 1 && t.starts_with('0') && t.bytes().any(|b| b != b'0' && b != b'_') {
            return Err(format!("invalid literal for int() with base 0: {s:?}"));
        }
        (10, t)
    };
    let clean: String = digits.chars().filter(|&c| c != '_').collect();
    if clean.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__")
    {
        return Err(format!("invalid literal for int() with base 0: {s:?}"));
    }
    u64::from_str_radix(&clean, radix)
        .map_err(|_| format!("invalid literal for int() with base 0: {s:?}"))
}

/// Python's `fmt_size`.
fn fmt_size(n: u64) -> String {
    if n >= 1 << 20 {
        format!("{:.1}M", n as f64 / (1u64 << 20) as f64)
    } else if n >= 1 << 10 {
        format!("{:.1}K", n as f64 / (1u64 << 10) as f64)
    } else {
        n.to_string()
    }
}

/// Python's `f"{n:,}"`.
fn commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Python's `str()` of a value from a JSON-like dict (None, bool, str, int, float).
fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::String(s) => s.clone(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() => py_repr(f),
            _ => n.to_string(),
        },
        other => other.to_string(),
    }
}

/// Python's `path.stem`-like split: `name.rsplit(".", 1)[0]`.
fn rsplit_stem(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) => &name[..i],
        None => name,
    }
}

/// `Path(out) if out else default`: an empty path counts as no path.
fn dest_or(out: Option<PathBuf>, default: PathBuf) -> PathBuf {
    match out {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => default,
    }
}

/// Prints one line and flushes stdout (for `print(..., end="", flush=True)`).
fn flush_stdout() {
    let _ = std::io::stdout().flush();
}

/// Prints a line to stderr and exits 1 (Python's `sys.exit(message)`).
fn exit_with_message(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(1)
}
