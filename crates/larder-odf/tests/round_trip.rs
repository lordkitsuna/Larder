//! Documents written by other programs survive Larder reading and writing
//! them.

use larder_odf::Limits;
use larder_odf::Package;
use larder_odf::XmlDocument;

const FIXTURES: [&str; 2] = ["libreoffice-text.odt", "libreoffice-sheet.ods"];

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|error| panic!("{path} reads: {error}"))
}

/// Every XML part read and written back, the rest as it was.
fn rewritten(package: &Package, limits: &Limits) -> Package {
    let mut copy = package.clone();
    for entry in package.entries() {
        if !entry.path.ends_with(".xml") {
            continue;
        }
        let document = XmlDocument::from_bytes(&entry.data, &entry.path, limits)
            .unwrap_or_else(|error| panic!("{} reads: {error}", entry.path));
        copy.set(
            &entry.path,
            document
                .to_xml()
                .unwrap_or_else(|error| panic!("{} writes: {error}", entry.path))
                .into_bytes(),
        );
    }
    copy
}

#[test]
fn documents_from_libreoffice_round_trip() {
    let limits = Limits::default();
    for name in FIXTURES {
        let package = Package::read(&fixture(name), &limits)
            .unwrap_or_else(|error| panic!("{name} reads: {error}"));
        assert!(
            package.get("content.xml").is_some() && package.get("styles.xml").is_some(),
            "{name} has its main parts"
        );
        let copy = rewritten(&package, &limits);
        let bytes = copy
            .write()
            .unwrap_or_else(|error| panic!("{name} writes: {error}"));
        let read = Package::read(&bytes, &limits)
            .unwrap_or_else(|error| panic!("{name} reads back: {error}"));
        assert_eq!(
            read.entries().len(),
            package.entries().len(),
            "{name} keeps every entry"
        );
        for (before, after) in package.entries().iter().zip(read.entries()) {
            assert_eq!(after.path, before.path, "{name} keeps the entries' order");
            if before.path.ends_with(".xml") {
                let before_tree = XmlDocument::from_bytes(&before.data, &before.path, &limits)
                    .unwrap_or_else(|error| panic!("{} reads: {error}", before.path));
                let after_tree = XmlDocument::from_bytes(&after.data, &after.path, &limits)
                    .unwrap_or_else(|error| panic!("{} reads back: {error}", after.path));
                assert_eq!(
                    after_tree, before_tree,
                    "{name}: {} keeps its tree",
                    before.path
                );
            } else {
                assert_eq!(
                    after.data, before.data,
                    "{name}: {} keeps its bytes",
                    before.path
                );
            }
        }
    }
}
