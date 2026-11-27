//! Android: installing a downloaded APK through the system installer
//! (`NudlActivity.installApk`: `ACTION_VIEW` on a `content://` URI that
//! `UpdateFiles` serves from `files/updates`), and the "install unknown
//! apps" permission (`Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES`).

use std::path::Path;

use jni::objects::{JString, JValue};
use jni::{jni_sig, jni_str};

use crate::android::with_activity;

/// Whether nudl may install apps (`PackageManager.canRequestPackageInstalls`).
pub(super) fn can_install_packages() -> bool {
    with_activity(|env, activity| {
        env.call_method(activity, jni_str!("canInstallPackages"), jni_sig!("()Z"), &[])?.z()
    })
    .unwrap_or(false)
}

/// Opens Android's "install unknown apps" setting for nudl.
pub(super) fn open_install_settings() {
    if let Err(e) = with_activity(|env, activity| {
        env.call_method(activity, jni_str!("openInstallSettings"), jni_sig!("()V"), &[])?;
        Ok(())
    }) {
        eprintln!("[nudl-gui] update: cannot open the install setting: {e}");
    }
}

/// Opens the system installer on `apk` (under `files/updates`).
pub(super) fn install_apk(apk: &Path) -> Result<(), String> {
    let answer = with_activity(|env, activity| {
        let arg = env.new_string(apk.to_string_lossy())?;
        let r = env
            .call_method(
                activity,
                jni_str!("installApk"),
                jni_sig!("(Ljava/lang/String;)Ljava/lang/String;"),
                &[JValue::Object(&arg)],
            )?
            .l()?;
        let text = env.cast_local::<JString>(r)?;
        text.try_to_string(env)
    })?;
    // Java answers "!why" when it failed.
    match answer.strip_prefix('!') {
        Some(why) => Err(why.to_owned()),
        None => Ok(()),
    }
}
