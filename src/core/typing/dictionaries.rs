//! Where the word lists come from: Android's own keyboard project, pinned to one
//! commit and checked before use. They are fetched for the languages in use.

use super::lexicon;
use sha2::{Digest, Sha256};
use std::io::{BufReader, Read, Write};

const BASE: &str = "https://android.googlesource.com/platform/packages/inputmethods/LatinIME/+/127336e9f29d69607eab55982324b210279ae8c5/dictionaries/";
/// The longest list, written out: a guard against a file that unpacks without end.
const MAX_UNPACKED: u64 = 64 * 1024 * 1024;

pub struct Source {
    pub name: &'static str,
    size: usize,
    sha256: &'static str,
}

const fn source(name: &'static str, size: usize, sha256: &'static str) -> Source {
    Source { name, size, sha256 }
}

pub const SOURCES: [Source; 25] = [
    source(
        "cs",
        948_263,
        "d9974c28a0535f68de55fbc6c914248e82382e52a79184f54883463e67e89c5d",
    ),
    source(
        "da",
        1_017_659,
        "a06d6ea0e51b5c5eed5fd16bacc9f392b24be0e59fd5fa43eda417969d7d4332",
    ),
    source(
        "de",
        1_293_447,
        "07ae553cd55f9901412065bad7617379908ed5f2a701d226ffde85a9b8ffd5c0",
    ),
    source(
        "el",
        1_134_961,
        "45ca1e21ff24322762f34b1feac4cb2427645a396621a1ea8aaebcf9217653e6",
    ),
    source(
        "en_GB",
        865_437,
        "2d8555b0f1e256be9953a4575595f2fc76d559bffdf3fa4c9bd7f263185d9b58",
    ),
    source(
        "en_US",
        883_015,
        "0f78dd455b532be169a23f233227b811fabced4b5bd7fc9c40cc05839793bcbd",
    ),
    source(
        "es",
        1_165_885,
        "889ad52bce2933e2a30a0560b8d5a76f5334500e776a7db7c7cb3e9e79fc2652",
    ),
    source(
        "fi",
        1_269_544,
        "df70a90f067026cab3cd9eb27482e954f3cd0bb194ffbf6aff342efcd56fa274",
    ),
    source(
        "fr",
        1_108_423,
        "cc917a0a81acab0ea12089c2fb06b5c6be98c75f23a7605bfdbbeb698abfd65e",
    ),
    source(
        "hr",
        1_014_511,
        "feeb7f587b07c49bf487320cdf8f3f829425a9e9ead1df4a93e4e2147837b2af",
    ),
    source(
        "it",
        935_024,
        "4ac1fa3b112130416843f5abc2a61fdbd2395a41fb6a719790cd7c45934218ec",
    ),
    source(
        "iw",
        465_924,
        "0fbbaa614e8512fdf2dfe7ce091c0fd011074eae654041a2ccd78459ca24c0fc",
    ),
    source(
        "lt",
        980_893,
        "63b296c5cf7a1a1da601c92933043caa402ae25c3845ddb705ccba0c902315b7",
    ),
    source(
        "lv",
        970_376,
        "dd5b95e848322ed265d1111864c26734d55e10b53183756e72339dc4ad98f190",
    ),
    source(
        "nb",
        964_757,
        "2a8076a48c03ab310bfee8df7f05ae9f587201a3de621019ebac8c4e01e10789",
    ),
    source(
        "nl",
        1_054_497,
        "a647ed5fdd846d3240572c9cb10fb8c30880df2ebefea6184a378adb713cd0cd",
    ),
    source(
        "pl",
        1_090_690,
        "75a7a488e014ec3b9dbdb2527f09bca6bb28c250232d9ba50cb0ee1f8738ea45",
    ),
    source(
        "pt_BR",
        879_877,
        "f9b7c2f610eacebc782c7d24e64d8ad2620b449defbac326507dfb5702c6c48b",
    ),
    source(
        "pt_PT",
        1_106_730,
        "5f95bd4c2b1ada44069e9551e9eff9f1dd572f42a9edac1b23a9d7bf0445971b",
    ),
    source(
        "ro",
        3_904_045,
        "47139886aea4be76bd5857a6c62cc2b84f2094d58cb2c7b8e7dc05e17452960f",
    ),
    source(
        "ru",
        1_397_626,
        "8ef73a234018d23f5ca9ccc6cb65adecfd5667e87a8b6c6f1ed13ab86abad16e",
    ),
    source(
        "sl",
        315_164,
        "f35d91b21722730450216f978f799d3daa9354ad9391130622df75efc59f6ecf",
    ),
    source(
        "sr",
        1_052_031,
        "a283ef2ae7a36e96baa894a9aebb7749f600cec189693c1cffd76545c6012d1d",
    ),
    source(
        "sv",
        1_140_879,
        "a8c8aa7d1c8dd65b331fcfb4baf739dddb87b146a5fe737ee0ac218686e379bb",
    ),
    source(
        "tr",
        926_338,
        "e474cd9e8c0ab3c332db96649d0de6ecd2ca41d3d851c01c562a2c2158b3c00b",
    ),
];

pub fn find(name: &str) -> Option<&'static Source> {
    SOURCES.iter().find(|source| source.name == name)
}

impl Source {
    pub fn url(&self) -> String {
        format!("{BASE}{}_wordlist.combined.gz?format=TEXT", self.name)
    }

    /// The most text the page may hold: the list in Base64, with room for line ends.
    pub const fn page_limit(&self) -> usize {
        self.size.div_ceil(3) * 4 + self.size / 40 + 64
    }

    /// Turns the downloaded page into the file the keyboard reads.
    pub fn build(&self, page: &str, out: &mut impl Write) -> anyhow::Result<()> {
        let packed = decode(page, self.size);
        self.build_from(&packed, out)
    }

    fn build_from(&self, packed: &[u8], out: &mut impl Write) -> anyhow::Result<()> {
        anyhow::ensure!(
            packed.len() == self.size && format!("{:x}", Sha256::digest(packed)) == self.sha256,
            "the {} word list is not the expected one",
            self.name
        );
        let text = flate2::read::GzDecoder::new(packed).take(MAX_UNPACKED);
        lexicon::compile(BufReader::with_capacity(64 * 1024, text), out)
    }
}

/// Base64, as the server sends it. A wrong character shows up in the checksum.
fn decode(page: &str, size: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(size);
    let (mut bits, mut held) = (0u32, 0);
    for byte in page.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        bits = bits << 6 | u32::from(value);
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_list_is_refused() {
        let source = find("en_US").expect("English");
        assert!(source.build("AAAA", &mut Vec::new()).is_err());
        assert!(source
            .build_from(&vec![0; source.size], &mut Vec::new())
            .is_err());
        assert!(source
            .url()
            .ends_with("/en_US_wordlist.combined.gz?format=TEXT"));
    }

    #[test]
    fn the_page_decodes_with_and_without_line_ends() {
        assert_eq!(decode("UG9ydGFs", 6), b"Portal");
        assert_eq!(decode("UG9y\ndGE=\n", 5), b"Porta");
    }

    /// With `PORTAL_TEST_WORDLISTS` naming a folder of the original files, every one must compile.
    #[test]
    fn every_language_compiles() {
        let Some(folder) = std::env::var_os("PORTAL_TEST_WORDLISTS") else {
            return;
        };
        for source in &SOURCES {
            let path =
                std::path::Path::new(&folder).join(format!("{}_wordlist.combined.gz", source.name));
            let packed = std::fs::read(path).expect("word list");
            let mut out = Vec::new();
            let started = std::time::Instant::now();
            source.build_from(&packed, &mut out).expect(source.name);
            println!(
                "{} {} KB {:?}",
                source.name,
                out.len() / 1024,
                started.elapsed()
            );
        }
    }
}
