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
use crate::web::terminal::{CloseTerminal, Closed, Paste};

fn files(folder: &Path) -> BTreeMap<String, String> {
    let paths = fs::read_dir(folder).into_iter().flatten().map(|entry| entry.unwrap().path());
    paths.map(|path| (path.file_name().unwrap().to_str().unwrap().into(), fs::read_to_string(path).unwrap())).collect()
}

/// Each type comes with those that it contains.
#[test]
fn the_types_of_the_page_are_up_to_date() {
    let folder = TemporaryFolder::new(&std::env::temp_dir()).unwrap();
    let config = Config::new().with_out_dir(folder.path()).with_import_extension(Some("ts")).with_large_int("number");
    macro_rules! export {
        ($($kind:ident)*) => { $($kind::export_all(&config).unwrap();)* };
    }
    export! {
        Failure FromPage ToPage Welcome Open Close ClosedFolder Typed Folder Changes Branches Target Sides OfChange SideOfCommit Undone More
        CommitFile OfCommit Location Entry Opening TextFile Save Saved NewEntry Rename Found Replace Replaced Search Name Names Links Wanted
        Together Ended WantedServer Programs Part Environments Choice CloseTerminal Closed Paste
    }

    let committed = Path::new(env!("CARGO_MANIFEST_DIR")).join("web/src/types");
    let types = files(folder.path());
    if files(&committed) != types {
        let _ = fs::remove_dir_all(&committed);
        fs::create_dir_all(&committed).unwrap();
        types.iter().for_each(|(name, text)| fs::write(committed.join(name), text).unwrap());
        panic!("web/src/types was out of date. It is written again now, so commit it.");
    }
}
