//! Obtain the default Android trust manager's issuer set from the host VM.
//! This is an anchor source for libcurl. Verification stays in the TLS backend.

use std::{ffi::c_void, sync::OnceLock};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use jni::{
    Env, JValue, JavaVM, jni_sig, jni_str,
    objects::{JByteArray, JObject, JObjectArray},
};

use super::CurlTlsConfig;

impl CurlTlsConfig {
    /// Register the Android VM without doing certificate I/O on the loader thread.
    ///
    /// # Safety
    /// The pointer must be the live JavaVM supplied to JNI_OnLoad. The VM
    /// and native library must outlive all network workers.
    pub unsafe fn register_android_vm(vm: *mut c_void) -> i32 {
        if vm.is_null() {
            return jni::sys::JNI_ERR;
        }
        // SAFETY: the Android embedding owns the VM for the process lifetime.
        unsafe { JavaVM::from_raw(vm.cast()) };
        jni::sys::JNI_VERSION_1_6
    }
}

pub(super) fn system_roots() -> Result<Option<&'static [u8]>> {
    static ROOTS: OnceLock<Vec<u8>> = OnceLock::new();
    if let Some(roots) = ROOTS.get() {
        return Ok(Some(roots));
    }
    // A native command-line process may have no VM. Leave its libcurl
    // defaults alone and allow a later JNI load to register the VM.
    let Ok(vm) = JavaVM::singleton() else {
        return Ok(None);
    };
    let roots = vm
        .attach_current_thread_for_scope(accepted_issuers)
        .context("read Android default trust anchors")?;
    // Only cache successful reads. An exception must never turn into a
    // partially populated or empty trust store.
    Ok(Some(ROOTS.get_or_init(|| roots)))
}

fn accepted_issuers(env: &mut Env<'_>) -> Result<Vec<u8>> {
    let class = jni_str!("javax/net/ssl/TrustManagerFactory");
    let algorithm = env
        .call_static_method(
            class,
            jni_str!("getDefaultAlgorithm"),
            jni_sig!("()Ljava/lang/String;"),
            &[],
        )?
        .l()?;
    let factory = env
        .call_static_method(
            class,
            jni_str!("getInstance"),
            jni_sig!("(Ljava/lang/String;)Ljavax/net/ssl/TrustManagerFactory;"),
            &[JValue::Object(&algorithm)],
        )?
        .l()?;
    env.call_method(
        &factory,
        jni_str!("init"),
        jni_sig!("(Ljava/security/KeyStore;)V"),
        &[JValue::Object(&JObject::null())],
    )?;
    let managers = env
        .call_method(
            &factory,
            jni_str!("getTrustManagers"),
            jni_sig!("()[Ljavax/net/ssl/TrustManager;"),
            &[],
        )?
        .l()?;
    let managers = JObjectArray::<JObject>::cast_local(env, managers)?;
    for index in 0..managers.len(env)? {
        let manager = managers.get_element(env, index)?;
        if !env.is_instance_of(&manager, jni_str!("javax/net/ssl/X509TrustManager"))? {
            continue;
        }
        let issuers = env
            .call_method(
                &manager,
                jni_str!("getAcceptedIssuers"),
                jni_sig!("()[Ljava/security/cert/X509Certificate;"),
                &[],
            )?
            .l()?;
        let issuers = JObjectArray::<JObject>::cast_local(env, issuers)?;
        let mut pem = Vec::new();
        for index in 0..issuers.len(env)? {
            // Bound local references independently of the size of the store.
            let der = env.with_local_frame(4, |env| -> Result<_> {
                let cert = issuers.get_element(env, index)?;
                let encoded = env
                    .call_method(cert, jni_str!("getEncoded"), jni_sig!("()[B"), &[])?
                    .l()?;
                let array = JByteArray::cast_local(env, encoded)?;
                Ok(env.convert_byte_array(array)?)
            })?;
            append_anchor(&mut pem, &der)?;
        }
        ensure!(!pem.is_empty(), "Android trust manager returned no issuers");
        return Ok(pem);
    }
    bail!("Android has no default X509TrustManager")
}

fn append_anchor(pem: &mut Vec<u8>, der: &[u8]) -> Result<()> {
    ensure!(!der.is_empty(), "empty Android trust anchor");
    pem.extend_from_slice(b"-----BEGIN CERTIFICATE-----\n");
    for line in STANDARD.encode(der).as_bytes().chunks(64) {
        pem.extend_from_slice(line);
        pem.push(b'\n');
    }
    pem.extend_from_slice(b"-----END CERTIFICATE-----\n");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_process_does_not_need_a_vm_for_explicit_ca_files() {
        assert_eq!(
            unsafe { CurlTlsConfig::register_android_vm(std::ptr::null_mut()) },
            jni::sys::JNI_ERR
        );
        assert!(system_roots().unwrap().is_none());
    }

    #[test]
    fn multiple_issuers_form_one_pem_bundle_without_files() {
        let mut pem = Vec::new();
        let mut expected = String::new();
        for host in ["first.test", "second.test"] {
            let issuer = rcgen::generate_simple_self_signed(vec![host.to_owned()]).unwrap();
            append_anchor(&mut pem, issuer.cert.der()).unwrap();
            expected.push_str(&issuer.cert.pem().replace("\r\n", "\n"));
        }
        assert!(append_anchor(&mut pem, &[]).is_err());
        assert_eq!(String::from_utf8(pem).unwrap(), expected);
    }
}
