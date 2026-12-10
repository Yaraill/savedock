use serde::Serialize;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

pub(crate) fn write_json(
    path: &Path,
    value: &(impl Serialize + ?Sized),
    sync_to_disk: bool,
) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("Veri klasörü bulunamadı."))?;
    fs::create_dir_all(dir)?;
    let mut temp = tempfile::Builder::new().suffix(".tmp").tempfile_in(dir)?;
    temp.write_all(&serde_json::to_vec_pretty(value)?)?;
    if sync_to_disk {
        temp.as_file().sync_all()?;
    }
    temp.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn replacement_publishes_only_complete_json_and_cleans_up_on_failure() {
        struct Paused<'a>(&'a Barrier, bool);
        impl Serialize for Paused<'_> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                self.0.wait();
                self.0.wait();
                if self.1 {
                    return Err(serde::ser::Error::custom("fixture"));
                }
                serializer.serialize_str("new")
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        for fail in [true, false] {
            write_json(&path, "old", true).unwrap();
            let barrier = Barrier::new(2);
            std::thread::scope(|scope| {
                let writer = scope.spawn(|| write_json(&path, &Paused(&barrier, fail), true));
                barrier.wait();
                let during = fs::read(&path);
                barrier.wait();
                assert_eq!(during.unwrap(), br#""old""#);
                assert_eq!(writer.join().unwrap().is_err(), fail);
            });
            let value: String = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(value, if fail { "old" } else { "new" });
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }
}
