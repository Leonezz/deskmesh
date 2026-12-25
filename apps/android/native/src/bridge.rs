use super::*;
use jni::objects::{GlobalRef, JObject, JString, JValue};
use jni::sys::{jboolean, jstring};
use jni::{JNIEnv, JavaVM};
use parking_lot::Mutex;
use std::panic::{AssertUnwindSafe, catch_unwind};
use tokio::runtime::{Builder, Runtime};

struct JavaUi {
    vm: JavaVM,
    session: GlobalRef,
}

impl AndroidUi for JavaUi {
    fn dispatch(&self, request: ControlRequest) -> Result<ControlResponse, String> {
        let mut env = self.vm.attach_current_thread().map_err(|e| e.to_string())?;
        let serialized = serde_json::to_string(&request).map_err(|e| e.to_string())?;
        let result: jni::errors::Result<String> = env.with_local_frame(8, |env| {
            let input = env.new_string(serialized)?;
            let output = env
                .call_method(
                    &self.session,
                    "dispatch",
                    "(Ljava/lang/String;)Ljava/lang/String;",
                    &[JValue::Object(&input)],
                )?
                .l()?;
            let output = JString::from(output);
            Ok(env.get_string(&output)?.into())
        });
        let reply = result.map_err(|_| {
            // The next request must not inherit a pending Java exception.
            let _ = env.exception_clear();
            "Android callback failed"
        })?;
        serde_json::from_str(&reply).map_err(|e| format!("Invalid Android response: {e}"))
    }
}

// A process has one enabled accessibility service. Keep an owned runtime and
// Java reference for its active session only, never pass pointers through Java.
static ACTIVE: Mutex<Option<(AndroidNode, Runtime)>> = Mutex::new(None);

fn as_java_string(
    mut env: JNIEnv,
    f: impl FnOnce(&mut JNIEnv) -> Result<Value, Box<dyn std::error::Error>>,
) -> jstring {
    let value = match catch_unwind(AssertUnwindSafe(|| f(&mut env))) {
        Ok(Ok(value)) => value,
        Ok(Err(err)) => json!({"error": err.to_string()}),
        Err(_) => json!({"error": "Android node failed"}),
    };
    env.new_string(value.to_string())
        .map(JString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_cc_zhuwenq_deskmesh_RemoteSession_nativeStart(
    env: JNIEnv,
    session: JObject,
    directory: JString,
    staging_dir: JString,
    id: JString,
    name: JString,
    display: JString,
    read_only: jboolean,
) -> jstring {
    as_java_string(env, |env| {
        let mut guard = ACTIVE.lock();
        if guard.is_some() {
            return Err("A session is already running".into());
        }
        let directory: String = env.get_string(&directory)?.into();
        let staging_dir: String = env.get_string(&staging_dir)?.into();
        let id: String = env.get_string(&id)?.into();
        let name = env.get_string(&name)?.into();
        let resolution = env.get_string(&display)?.into();
        let ui = Arc::new(JavaUi {
            vm: env.get_java_vm()?,
            session: env.new_global_ref(session)?,
        });
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let node = {
            let _enter = runtime.enter();
            AndroidNode::start(
                Path::new(&directory),
                Path::new(&staging_dir),
                NodeId::new(id),
                name,
                resolution,
                read_only != 0,
                TransportConfig::default(),
                ui,
            )?
        };
        let status = node.local_status(false);
        *guard = Some((node, runtime));
        Ok(status)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_cc_zhuwenq_deskmesh_RemoteSession_nativeStatus(
    env: JNIEnv,
    _: JObject,
    pair: jboolean,
) -> jstring {
    as_java_string(env, |_| {
        let guard = ACTIVE.lock();
        let (node, _) = guard.as_ref().ok_or("No active session")?;
        Ok(node.local_status(pair != 0))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_cc_zhuwenq_deskmesh_RemoteSession_nativeStop(_: JNIEnv, _: JObject) {
    if let Some((node, runtime)) = ACTIVE.lock().take() {
        drop(node);
        runtime.shutdown_background();
    }
}
