use std::{fs, path::Path};

pub fn copy_dir(src: &Path, dest: &Path) {
    fs::create_dir_all(dest).unwrap();
    for item in fs::read_dir(src).unwrap() {
        let entry = item.unwrap();
        let out = dest.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &out);
        } else {
            fs::copy(entry.path(), &out).unwrap();
            fs::File::options()
                .write(true)
                .open(out)
                .unwrap()
                .set_modified(entry.metadata().unwrap().modified().unwrap())
                .unwrap();
        }
    }
}
