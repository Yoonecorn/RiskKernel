use super::*;
use std::fs;
use tempfile::{NamedTempFile, TempDir};

pub(super) fn simulate(
    files: &Files,
    loss_path: Option<&Path>,
    run: impl FnOnce(Option<&mut dyn Write>) -> Result<Value>,
) -> Result<()> {
    let mut loss = loss_path.map(temporary_output).transpose()?;
    let mut result = None;
    let write = || {
        let value = if let (Some(path), Some(file)) = (loss_path, &mut loss) {
            let mut writer = BufWriter::new(file.as_file_mut());
            let value = run(Some(&mut writer)).map_err(|mut err| {
                if err.code == 5 {
                    err.message = format!("{}: {}", path.display(), err.message);
                }
                err
            })?;
            writer.flush().map_err(|err| io_at(path, err))?;
            value
        } else {
            run(None)?
        };
        let bytes = render(files.format, &value)?;
        if let Some(path) = files.output.as_deref() {
            let file = result.insert(temporary_output(path)?);
            write_rendered(file.as_file_mut(), &bytes).map_err(|err| io_at(path, err))?;
            file.as_file().sync_all().map_err(|err| io_at(path, err))?;
        }
        let mut publish_result = || {
            if let Some(path) = files.output.as_deref() {
                publish(result.take().unwrap(), path, files.force)
            } else {
                let mut writer = BufWriter::new(io::stdout().lock());
                write_rendered(&mut writer, &bytes)
                    .and_then(|_| writer.flush())
                    .map_err(|err| Error::io(format!("stdout: {err}")))
            }
        };
        if let (Some(path), Some(file)) = (loss_path, loss.as_ref()) {
            file.as_file().sync_all().map_err(|err| io_at(path, err))?;
            publish_pair(loss.take().unwrap(), path, files.force, publish_result)
        } else {
            publish_result()
        }
    };
    write().map_err(|mut err| {
        for file in [loss, result].into_iter().flatten() {
            clean_stage(file, &mut err);
        }
        err
    })
}

fn io_at(path: &Path, err: impl std::fmt::Display) -> Error {
    Error::io(format!("{}: {err}", path.display()))
}

fn clean_stage(file: NamedTempFile, err: &mut Error) {
    let path = file.path().to_owned();
    if let Err(cleanup) = file.close()
        && cleanup.kind() != io::ErrorKind::NotFound
    {
        add_failure(
            err,
            &format!("cannot remove staging file {}", path.display()),
            cleanup,
        );
    }
}

fn add_failure(err: &mut Error, action: &str, failure: io::Error) {
    err.message.push_str(&format!("; {action}: {failure}"));
}

fn publish(file: NamedTempFile, path: &Path, force: bool) -> Result<()> {
    let staged_path = file.path().to_owned();
    let published = if force {
        file.persist(path)
    } else {
        file.persist_noclobber(path)
    };
    if let Err(failure) = published {
        let mut err = io_at(path, failure.error);
        clean_stage(failure.file, &mut err);
        return Err(err);
    }
    // The no-clobber implementation may link and then unlink on some filesystems.
    // Report a cleanup failure even if the destination was successfully published.
    if let Err(err) = fs::remove_file(&staged_path)
        && err.kind() != io::ErrorKind::NotFound
    {
        eprintln!(
            "riskkernel: cannot remove staging file {}: {err}",
            staged_path.display()
        );
    }
    Ok(())
}

const BACKUP: &str = "previous-loss";

fn preserve(path: &Path, force: bool) -> Result<Option<TempDir>> {
    if !force {
        return Ok(None);
    }
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(io_at(path, err)),
    };
    if !(metadata.is_file() || metadata.is_symlink()) {
        return Err(io_at(
            path,
            "loss output must be a regular file or symbolic link",
        ));
    }
    let backup = tempfile::Builder::new()
        .prefix(".riskkernel-recovery-")
        .tempdir_in(output_parent(path))
        .map_err(|err| io_at(path, err))?;
    // Keep a link to the previous inode without copying or moving the live path.
    if let Err(failure) = fs::hard_link(path, backup.path().join(BACKUP)) {
        let mut err = io_at(
            path,
            format!("cannot preserve previous loss output: {failure}"),
        );
        clean_backup(backup, Some(&mut err));
        return Err(err);
    }
    Ok(Some(backup))
}

fn clean_backup(backup: TempDir, err: Option<&mut Error>) {
    let path = backup.path().to_owned();
    if let Err(cleanup) = backup.close() {
        let action = format!("cannot remove recovery directory {}", path.display());
        if let Some(err) = err {
            add_failure(err, &action, cleanup);
        } else {
            eprintln!("riskkernel: {action}: {cleanup}");
        }
    }
}

fn publish_pair(
    loss: NamedTempFile,
    path: &Path,
    force: bool,
    publish_result: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let backup = match preserve(path, force) {
        Ok(backup) => backup,
        Err(mut err) => {
            clean_stage(loss, &mut err);
            return Err(err);
        }
    };
    if let Err(mut err) = publish(loss, path, force) {
        if let Some(backup) = backup {
            clean_backup(backup, Some(&mut err));
        }
        return Err(err);
    }

    let mut err = match publish_result() {
        Ok(()) => {
            if let Some(backup) = backup {
                clean_backup(backup, None);
            }
            return Ok(());
        }
        Err(err) => err,
    };
    if let Some(backup) = backup {
        if let Err(failure) = fs::rename(backup.path().join(BACKUP), path) {
            let retained = backup.keep().join(BACKUP);
            add_failure(
                &mut err,
                &format!(
                    "cannot restore {} from {}",
                    path.display(),
                    retained.display()
                ),
                failure,
            );
        } else {
            clean_backup(backup, Some(&mut err));
        }
    } else if let Err(failure) = fs::remove_file(path)
        && failure.kind() != io::ErrorKind::NotFound
    {
        add_failure(
            &mut err,
            &format!("cannot remove {}", path.display()),
            failure,
        );
    }
    Err(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rollback_reports_a_new_loss_it_cannot_remove() {
        let dir = tempfile::tempdir().unwrap();
        let loss = dir.path().join("loss.f64");
        let stage = temporary_output(&loss).unwrap();
        let err = publish_pair(stage, &loss, false, || {
            // Simulate a filesystem obstacle after publication, before rollback.
            fs::remove_file(&loss).unwrap();
            fs::create_dir(&loss).unwrap();
            Err(Error::io("injected result failure"))
        })
        .unwrap_err();
        assert_eq!(err.code, 5);
        assert!(err.message.contains("injected result failure"));
        assert!(
            err.message
                .contains(&format!("cannot remove {}", loss.display()))
        );
        assert!(loss.is_dir());
    }

    #[test]
    fn rollback_retains_the_backup_when_restoration_fails() {
        let dir = tempfile::tempdir().unwrap();
        let loss = dir.path().join("loss.f64");
        fs::write(&loss, b"previous loss").unwrap();
        let stage = temporary_output(&loss).unwrap();
        let err = publish_pair(stage, &loss, true, || {
            fs::remove_file(&loss).unwrap();
            fs::create_dir(&loss).unwrap();
            Err(Error::io("injected result failure"))
        })
        .unwrap_err();
        assert!(err.message.contains("injected result failure"));
        assert!(
            err.message
                .contains(&format!("cannot restore {}", loss.display()))
        );
        let backup = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path().join(BACKUP))
            .find(|path| path.is_file())
            .unwrap();
        assert!(err.message.contains(backup.to_str().unwrap()));
        assert_eq!(fs::read(backup).unwrap(), b"previous loss");
    }

    #[test]
    fn failed_staging_cleanup_reports_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let stage = temporary_output(&dir.path().join("loss.f64")).unwrap();
        let staged_path = stage.path().to_owned();
        fs::remove_file(&staged_path).unwrap();
        fs::create_dir(&staged_path).unwrap();
        let mut err = Error::io("injected publication failure");
        clean_stage(stage, &mut err);
        assert!(err.message.contains("injected publication failure"));
        assert!(err.message.contains(&format!(
            "cannot remove staging file {}",
            staged_path.display()
        )));
    }

    #[cfg(unix)]
    #[test]
    fn rollback_restores_a_relative_symlink_without_touching_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let loss = dir.path().join("loss.f64");
        let target = dir.path().join("target");
        fs::write(&target, b"original target").unwrap();
        std::os::unix::fs::symlink("target", &loss).unwrap();

        let stage = temporary_output(&loss).unwrap();
        let err = publish_pair(stage, &loss, true, || {
            assert!(!fs::symlink_metadata(&loss).unwrap().is_symlink());
            Err(Error::io("injected result failure"))
        })
        .unwrap_err();
        assert_eq!(err.message, "injected result failure");
        assert_eq!(fs::read_link(&loss).unwrap(), Path::new("target"));
        assert_eq!(fs::read(&target).unwrap(), b"original target");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
