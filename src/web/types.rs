use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use ts_rs::{Config, TS};

use crate::files::TemporaryFolder;
use crate::web::api::Failure;
use crate::web::files::names::{Links, Name, Names};
use crate::web::files::search::{Found, Replace, Replaced, Search};
use crate::web::files::{Entry, Location, NewEntry, Opening, Rename, Save, Saved, TextFile, Together, Wanted};
use crate::web::git::branches::{Branches, Target};
use crate::web::git::changes::{Changes, OfChange, Sides};
use crate::web::git::commits::{CommitFile, More, OfCommit, SideOfCommit, Undone};
use crate::web::language::environment::{Choice, Environments, Part};
use crate::web::language::programs::Programs;
use crate::web::language::{Ended, WantedServer};
use crate::web::projects::{Close, ClosedFolder, Folder, Open, Typed, Welcome};
use crate::web::tab::{FromPage, ToPage};
use crate::web::terminal::{CloseTerminal, Closed};

fn files(folder: &Path) -> BTreeMap<String, String> {
    let paths = fs::read_dir(folder).into_iter().flatten().map(|entry| entry.unwrap().path());
    paths.map(|path| (path.file_name().unwrap().to_str().unwrap().into(), fs::read_to_string(path).unwrap())).collect()
}

/// Each type comes with those that it contains.
#[test]
fn the_types_of_the_page_are_up_to_date() {
    let folder = TemporaryFolder::new(&std::env::temp_dir()).unwrap();
    let config = Config::new().with_out_dir(folder.path()).with_import_extension(Some("ts")).with_large_int("number");
    Failure::export_all(&config).unwrap();
    FromPage::export_all(&config).unwrap();
    ToPage::export_all(&config).unwrap();
    Welcome::export_all(&config).unwrap();
    Open::export_all(&config).unwrap();
    Close::export_all(&config).unwrap();
    ClosedFolder::export_all(&config).unwrap();
    Typed::export_all(&config).unwrap();
    Folder::export_all(&config).unwrap();
    Changes::export_all(&config).unwrap();
    Branches::export_all(&config).unwrap();
    Target::export_all(&config).unwrap();
    Sides::export_all(&config).unwrap();
    OfChange::export_all(&config).unwrap();
    SideOfCommit::export_all(&config).unwrap();
    Undone::export_all(&config).unwrap();
    More::export_all(&config).unwrap();
    CommitFile::export_all(&config).unwrap();
    OfCommit::export_all(&config).unwrap();
    Location::export_all(&config).unwrap();
    Entry::export_all(&config).unwrap();
    Opening::export_all(&config).unwrap();
    TextFile::export_all(&config).unwrap();
    Save::export_all(&config).unwrap();
    Saved::export_all(&config).unwrap();
    NewEntry::export_all(&config).unwrap();
    Rename::export_all(&config).unwrap();
    Found::export_all(&config).unwrap();
    Replace::export_all(&config).unwrap();
    Replaced::export_all(&config).unwrap();
    Search::export_all(&config).unwrap();
    Name::export_all(&config).unwrap();
    Names::export_all(&config).unwrap();
    Links::export_all(&config).unwrap();
    Wanted::export_all(&config).unwrap();
    Together::export_all(&config).unwrap();
    Ended::export_all(&config).unwrap();
    WantedServer::export_all(&config).unwrap();
    Programs::export_all(&config).unwrap();
    Part::export_all(&config).unwrap();
    Environments::export_all(&config).unwrap();
    Choice::export_all(&config).unwrap();
    CloseTerminal::export_all(&config).unwrap();
    Closed::export_all(&config).unwrap();

    let committed = Path::new(env!("CARGO_MANIFEST_DIR")).join("web/src/types");
    let types = files(folder.path());
    if files(&committed) != types {
        let _ = fs::remove_dir_all(&committed);
        fs::create_dir_all(&committed).unwrap();
        types.iter().for_each(|(name, text)| fs::write(committed.join(name), text).unwrap());
        panic!("web/src/types was out of date. It is written again now, so commit it.");
    }
}
