use super::*;

// Use a single directory descriptor for both names. Never replace an existing
// directory, even if it was created after the management listing was read.
pub(super) fn local(src: &str, dst: &str) -> io::Result<()> {
    if !safe(src) || !safe(dst) || src == "/" || dst == "/" || parent(src) != parent(dst) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let base = root(&storage_root())?;
    check(&base, src)?;
    let folder = base.open_dir(relative(parent(src)))?;
    if !folder.symlink_metadata(name(src))?.is_dir() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{RenameFlags, renameat_with};
        renameat_with(
            &folder,
            name(src),
            &folder,
            name(dst),
            RenameFlags::NOREPLACE,
        )?;
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        match folder.symlink_metadata(name(dst)) {
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        folder.rename(name(src), &folder, name(dst))
    }
}

impl Changes {
    fn rename_local(&mut self, src: &str, dst: &str) -> Result<()> {
        local(src, dst).map_err(|err| match err.kind() {
            io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound => conflict(),
            _ => unavailable(),
        })?;
        self.undo
            .push(Undo::RenamedDirectory(src.into(), dst.into()));
        Ok(())
    }

    pub(in crate::files) async fn rename_directory(
        &mut self,
        c: &mut PgConnection,
        src: &str,
        dst: &str,
    ) -> Result<()> {
        let mirror = env("FILE_STORAGE_MODE", "local") == "mirror";
        let from = key(src);
        let to = key(dst);
        if mirror
            && !sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock(931650015)")
                .fetch_one(&mut *c)
                .await?
        {
            return Err(ApiError::new(
                409,
                "path",
                "storage_busy",
                "资料正在同步，请稍后重试。",
            ));
        }
        if remote() || mirror {
            if sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM common_storageentry WHERE name=$1 OR starts_with(name,$1||'/'))"
            ).bind(&to).fetch_one(&mut *c).await? {
                return Err(conflict());
            }
            // Object keys are content-addressed. Only the path-derived keys and
            // their deferred page references move, in the same transaction.
            let count = sqlx::query(
                "WITH moved AS (
                    SELECT token,$2 || substr(name,length($1)+1) AS target
                    FROM common_storageentry WHERE name=$1 OR starts_with(name,$1||'/')
                 ), mapping AS (
                    SELECT token,target,encode(sha256(convert_to(target,'UTF8')),'hex') AS new_token FROM moved
                 ), pages AS (
                    UPDATE common_storagepage p SET entry_id=m.new_token FROM mapping m WHERE p.entry_id=m.token
                 )
                 UPDATE common_storageentry e SET token=m.new_token,name=m.target,
                    parent=encode(sha256(convert_to(regexp_replace(m.target,'/[^/]+$',''),'UTF8')),'hex')
                 FROM mapping m WHERE e.token=m.token"
            ).bind(&from).bind(&to).execute(&mut *c).await?.rows_affected();
            if remote() && count == 0 {
                return Err(conflict());
            }
            if mirror {
                sqlx::query(
                    "UPDATE common_storagechange SET name=$2 || substr(name,length($1)+1),
                     token=encode(sha256(convert_to($2 || substr(name,length($1)+1),'UTF8')),'hex'),
                     generation=gen_random_uuid() WHERE name=$1 OR starts_with(name,$1||'/')",
                )
                .bind(&from)
                .bind(&to)
                .execute(&mut *c)
                .await?;
            }
        }
        mark_storage(c, &to).await?;
        record_change(c, src, Some(dst)).await?;
        if !remote() {
            if fold(src) == fold(dst) {
                let tmp = join(parent(src), &format!(".rename-{}", random()));
                self.rename_local(src, &tmp)?;
                self.rename_local(&tmp, dst)?;
            } else {
                self.rename_local(src, dst)?;
            }
        }
        Ok(())
    }
}
