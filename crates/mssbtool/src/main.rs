use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

use mssb_core::{assets, builddisc, decomp, disc, pack};

mod editor;

/// Disc tooling for Mario Superstar Baseball mods.
#[derive(Parser)]
#[command(name = "mssbtool", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Extract a disc image (or copy an extracted folder) and decompress the RELs from aaaa.dat.
    Extract {
        /// Disc image (ISO, RVZ, WIA, CISO, GCZ, ...) or an already-extracted folder
        disc: PathBuf,
        /// Output folder (sys/ and files/ are written here)
        out_dir: PathBuf,
        /// Write only what the build needs (sys/, aaaa.dat and the RELs);
        /// build-disc then reads the other files from the disc image
        #[arg(long)]
        code_only: bool,
    },
    /// Write aaaa.dat (LZSS-compressed RELs) and main.dol with relFileTable rewritten.
    Pack {
        /// Input main.dol
        #[arg(long)]
        dol: PathBuf,
        /// Linked main.elf (used to find the relFileTable symbol)
        #[arg(long)]
        elf: PathBuf,
        /// A REL as name=path; give menus, game and debug
        #[arg(long = "rel", value_name = "NAME=PATH")]
        rels: Vec<String>,
        /// Output folder for aaaa.dat and main.dol
        #[arg(long)]
        out: PathBuf,
        /// Asset records to rewrite (records.txt from `assets pack`)
        #[arg(long)]
        records: Option<PathBuf>,
    },
    /// Build a GameCube ISO (OUT ends in .iso) or an extracted folder from a vanilla disc.
    BuildDisc {
        /// Vanilla disc: an image (ISO, RVZ, CISO, ...) or an extracted folder (output of `extract`)
        orig_dir: PathBuf,
        /// Output .iso file, or a folder
        out: PathBuf,
        /// Replace a disc file, e.g. sys/main.dol=build/main.dol (repeatable)
        #[arg(long = "file", value_name = "DISC_PATH=HOST_PATH")]
        files: Vec<String>,
        /// Replace the disc files a list names, one DISC_PATH=HOST_PATH per line
        #[arg(long = "file-list", value_name = "PATH")]
        file_lists: Vec<PathBuf>,
        /// Patch a disc file with a patch from `assets pack`, e.g. files/ZZZZ.dat=zzzz.patch
        #[arg(long = "patch", value_name = "DISC_PATH=PATCH")]
        patches: Vec<String>,
        /// Folder output: copy unchanged files instead of symlinking them
        #[arg(long)]
        copy: bool,
    },
    /// The files inside ZZZZ.dat, as loose files.
    #[command(subcommand)]
    Assets(AssetsCmd),
    /// A copy of mssb-dtk: put the disc's files into it, and build its ISO.
    #[command(subcommand)]
    Decomp(DecompCmd),
    /// The MSSB Editor's commands: browse, extract, edit and export the game's files.
    #[command(subcommand)]
    Editor(editor::EditorCmd),
}

#[derive(Subcommand)]
enum DecompCmd {
    /// Put the files the build needs in orig/ and the assets in assets/ (assets_GYQJ01/ and
    /// assets_GYQP01/ for the other releases). Edited assets are kept.
    Extract {
        /// The release to work on: GYQE01 (American), GYQJ01 (Japanese) or GYQP01 (European)
        #[arg(long, default_value = "GYQE01", value_name = "ID")]
        version: String,
        /// The decomp folder
        folder: PathBuf,
        /// Your disc image, or an extracted folder
        disc: PathBuf,
    },
    /// Compile the code and write build/<ID>/mssb.iso with it and the edited assets.
    Build {
        /// The release to work on: GYQE01 (American), GYQJ01 (Japanese) or GYQP01 (European)
        #[arg(long, default_value = "GYQE01", value_name = "ID")]
        version: String,
        /// The decomp folder
        folder: PathBuf,
    },
    /// Write build/<ID>/include/added_assets.h, which names the files in added/ for C code.
    /// `build` does this itself; use it to compile with ninja or for an editor's completion.
    Header {
        /// The release to work on: GYQE01 (American), GYQJ01 (Japanese) or GYQP01 (European)
        #[arg(long, default_value = "GYQE01", value_name = "ID")]
        version: String,
        /// The decomp folder
        folder: PathBuf,
    },
}

#[derive(Subcommand)]
enum AssetsCmd {
    /// Decompress the files listed in the manifest from ZZZZ.dat into a folder.
    Extract {
        /// Vanilla disc: an image or an extracted folder
        disc: PathBuf,
        /// The manifest (config/<version>/assets.txt)
        #[arg(long)]
        manifest: PathBuf,
        /// Output folder (assets/)
        #[arg(long)]
        out: PathBuf,
        /// Where to write the original files' SHA-1s
        #[arg(long)]
        hashes: PathBuf,
        /// Replace files that differ from the original (edits are kept otherwise)
        #[arg(long)]
        overwrite: bool,
    },
    /// Write a ZZZZ.dat patch and the records to rewrite, for the files that changed.
    Pack {
        /// Vanilla disc: an image or an extracted folder
        disc: PathBuf,
        #[arg(long)]
        manifest: PathBuf,
        /// The assets folder
        #[arg(long)]
        assets: PathBuf,
        /// The SHA-1s `assets extract` wrote
        #[arg(long)]
        hashes: PathBuf,
        /// Output folder for zzzz.patch and records.txt
        #[arg(long)]
        out: PathBuf,
    },
}

fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Extract {
            disc,
            out_dir,
            code_only,
        } => disc::extract(&disc, &out_dir, code_only),
        Cmd::Pack {
            dol,
            elf,
            rels,
            out,
            records,
        } => pack::pack(&pack::Options {
            dol,
            elf,
            rels,
            out,
            records,
            added: Default::default(),
        })
        .map(|_| ()),
        Cmd::BuildDisc {
            orig_dir,
            out,
            files,
            file_lists,
            patches,
            copy,
        } => {
            let mut replacements = files
                .iter()
                .map(|f| builddisc::parse_replacement(f))
                .collect::<Result<Vec<_>>>()?;
            for l in &file_lists {
                replacements.extend(builddisc::read_file_list(l)?);
            }
            let patches = patches
                .iter()
                .map(|f| builddisc::parse_replacement(f))
                .collect::<Result<Vec<_>>>()?;
            builddisc::build_disc(&builddisc::Options {
                added: vec![],
                orig_dir,
                out,
                replacements,
                patches,
                copy,
                header: None,
            })
        }
        Cmd::Assets(AssetsCmd::Extract {
            disc,
            manifest,
            out,
            hashes,
            overwrite,
        }) => assets::extract(&disc, &manifest, &out, &hashes, overwrite),
        Cmd::Assets(AssetsCmd::Pack {
            disc,
            manifest,
            assets: dir,
            hashes,
            out,
        }) => assets::pack(&disc, &manifest, &dir, &hashes, &out),
        Cmd::Decomp(DecompCmd::Extract {
            version,
            folder,
            disc,
        }) => decomp::release(&version)
            .and_then(|r| decomp::extract(&folder, r, &disc, &mut |l| println!("{l}"))),
        Cmd::Decomp(DecompCmd::Build { version, folder }) => decomp::release(&version)
            .and_then(|r| decomp::build(&folder, r, &mut |l| println!("{l}")))
            .map(|_| ()),
        Cmd::Decomp(DecompCmd::Header { version, folder }) => {
            let r = decomp::release(&version)?;
            match decomp::write_header(&folder, r)? {
                Some(p) => println!("Wrote {}", p.display()),
                None => println!(
                    "{} has no added/ folder, so it needs no header",
                    folder.display()
                ),
            }
            Ok(())
        }
        Cmd::Editor(cmd) => editor::run(cmd),
    }
}
