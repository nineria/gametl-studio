//! Games with a `js/LQ_Assets.js` loader keep their pictures locked: `LQA1`, a 12-byte nonce, the 16-byte AES-256-GCM
//! tag, then the data, with the lower-cased path from the game's content folder ("img/…") as additional data. The key
//! is in the game's own script. Its loader refuses a plain file, so an edited picture is locked again.
use base64::Engine as _;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use sha2::{Digest, Sha256};
use std::path::Path;

const MAGIC: &[u8] = b"LQA1";
const HEAD: usize = 32;

pub type Key = [u8; 32];

/// The key in the loader script of the game whose content folder this is.
pub fn key_of(content: &Path) -> Option<Key> {
    let script = std::fs::read_to_string(content.join("js").join("LQ_Assets.js")).ok()?;
    let found = regex::Regex::new(r"Buffer\.from\('([A-Za-z0-9+/]{43}=)',\s*'base64'\)").ok()?.captures(&script)?;
    base64::engine::general_purpose::STANDARD.decode(&found[1]).ok()?.try_into().ok()
}

pub fn is_locked(raw: &[u8]) -> bool {
    raw.starts_with(MAGIC)
}

fn cipher(key: &Key) -> Option<LessSafeKey> {
    UnboundKey::new(&AES_256_GCM, key).ok().map(LessSafeKey::new)
}

/// `name`: the file's path from the content folder, "img/…".
pub fn open(key: &Key, name: &str, raw: &[u8]) -> Option<Vec<u8>> {
    if raw.len() < HEAD || !is_locked(raw) {
        return None;
    }
    let nonce = Nonce::try_assume_unique_for_key(&raw[4..16]).ok()?;
    // ring wants the tag after the data
    let mut data = [&raw[HEAD..], &raw[16..HEAD]].concat();
    let len = cipher(key)?.open_in_place(nonce, Aad::from(name.to_lowercase()), &mut data).ok()?.len();
    data.truncate(len);
    Some(data)
}

pub fn lock(key: &Key, name: &str, plain: &[u8]) -> Option<Vec<u8>> {
    // the nonce comes from what is locked: the same picture gives the same file, a different one a different nonce
    let hash = Sha256::new().chain_update(name.to_lowercase()).chain_update([0]).chain_update(plain).finalize();
    let nonce: [u8; 12] = hash[..12].try_into().ok()?;
    let mut data = plain.to_vec();
    let tag = cipher(key)?
        .seal_in_place_separate_tag(Nonce::assume_unique_for_key(nonce), Aad::from(name.to_lowercase()), &mut data)
        .ok()?;
    Some([MAGIC, &nonce, tag.as_ref(), &data].concat())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_locked_picture_opens_again_only_under_its_own_name() {
        let key = [7u8; 32];
        let locked = super::lock(&key, "img/pictures/A.png", b"picture bytes").unwrap();
        assert!(super::is_locked(&locked));
        assert_eq!(super::open(&key, "img/pictures/a.png", &locked).as_deref(), Some(&b"picture bytes"[..]));
        assert_eq!(super::open(&key, "img/pictures/B.png", &locked), None);
        assert_eq!(super::open(&key, "img/pictures/A.png", &locked[..20]), None);
    }

    #[test]
    fn the_key_is_read_from_the_games_script() {
        let dir = std::env::temp_dir().join(format!("gametl-lqa-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("js")).unwrap();
        let b64 = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
        std::fs::write(dir.join("js/LQ_Assets.js"), format!("var seed = Buffer.from('{b64}','base64');")).unwrap();
        assert_eq!(super::key_of(&dir), Some(std::array::from_fn(|i| i as u8)));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
