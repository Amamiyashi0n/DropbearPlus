//! One QuickJS context per blocking MCP stream. No global interpreter, worker
//! queue, native helper broker or environment mutation is required.
use super::*;
use std::time::{Duration, Instant};

pub(super) type Engine = (
    Runtime,
    Context,
    OutputBuffer,
    OutputBuffer,
    Arc<Mutex<Option<Instant>>>,
);
pub(crate) type Target = (Option<u32>, Option<String>);

pub(crate) struct CuaRepl {
    engine: Option<Engine>,
    dirs: Vec<String>,
    target: Target,
    // Track a bounded history so retried end-of-turn notifications are harmless.
    ended: std::collections::VecDeque<(String, String)>,
}

impl Default for CuaRepl {
    fn default() -> Self {
        let sid = env::var("CUA_SESSION")
            .ok()
            .and_then(|v| v.trim().parse().ok());
        let user = env::var("CUA_USER")
            .ok()
            .filter(|s| !s.trim().is_empty() && sid.is_none());
        Self {
            engine: None,
            dirs: vec![],
            target: (sid, user),
            ended: Default::default(),
        }
    }
}

impl CuaRepl {
    pub fn set_target(&mut self, target: Target) -> Result<(), String> {
        if let Some((_, ctx, _, _, _)) = &self.engine {
            Self::bind_target(ctx, &target)?;
        }
        self.target = target;
        Ok(())
    }

    fn bind_target(ctx: &Context, target: &Target) -> Result<(), String> {
        ctx.with(|c| {
            let obj = rquickjs::Object::new(c.clone())?;
            if let Some(id) = target.0 {
                obj.set("sessionId", id)?;
            } else if let Some(user) = &target.1 {
                obj.set("user", user.as_str())?;
            }
            c.globals().set("__cuaTarget", obj)
        })
        .map_err(|e| e.to_string())
    }

    pub fn target(&self) -> Target {
        self.target.clone()
    }

    pub fn reset(&mut self) {
        self.engine = None;
    }

    pub fn first_end(&mut self, session: &str, turn: &str) -> bool {
        if turn.is_empty() {
            return true;
        }
        let key = (session.to_owned(), turn.to_owned());
        if self.ended.contains(&key) {
            return false;
        }
        if self.ended.len() >= 128 {
            self.ended.pop_front();
        }
        self.ended.push_back(key);
        true
    }

    pub fn add_dir(&mut self, dir: &str) -> Result<(), String> {
        if dir.trim().is_empty() {
            return Err("expected a non-empty module directory".into());
        }
        if self.dirs.iter().any(|d| d == dir) {
            return Ok(());
        }
        let mut next = self.dirs.clone();
        next.push(dir.to_owned());
        if let Some((_, ctx, _, _, _)) = &self.engine {
            Self::bind_dirs(ctx, &next)?;
        }
        self.dirs = next;
        Ok(())
    }

    fn bind_dirs(ctx: &Context, dirs: &[String]) -> Result<(), String> {
        ctx.with(|c| c.globals().set("__cuaNodeModuleDirs", dirs.to_vec()))
            .map_err(|e| e.to_string())
    }

    pub fn eval(&mut self, code: &str, timeout_ms: Option<u64>) -> Result<CuaReplOutcome, String> {
        if timeout_ms == Some(0) {
            return Err("timeout_ms must be positive".into());
        }
        let deadline = timeout_ms
            .map(|ms| {
                Instant::now()
                    .checked_add(Duration::from_millis(ms))
                    .ok_or("timeout_ms out of range")
            })
            .transpose()?;
        if self.engine.is_none() {
            let engine = init_persistent_repl_runtime()?;
            Self::bind_target(&engine.1, &self.target)?;
            Self::bind_dirs(&engine.1, &self.dirs)?;
            self.engine = Some(engine);
        }
        let (rt, ctx, out, err, limit) = self.engine.as_ref().unwrap();
        *limit.lock().unwrap() = deadline;
        if let Some(until) = deadline {
            rt.set_interrupt_handler(Some(Box::new(move || Instant::now() >= until)));
        }
        let result = eval_with_deadline(ctx, out, err, code, deadline);
        // The JS API can change the active desktop, including via ensureSession.
        // Resolve it while the interrupt handler is still installed.
        if let Ok(target) = ctx.with(|c| -> rquickjs::Result<Target> {
            let obj: rquickjs::Object = c.globals().get("__cuaTarget")?;
            let sid: Option<u32> = obj.get("sessionId")?;
            let user = if sid.is_none() {
                obj.get("user")?
            } else {
                None
            };
            Ok((sid, user))
        }) {
            self.target = target;
        }
        rt.set_interrupt_handler(None);
        if deadline.is_some_and(|d| Instant::now() >= d) {
            // Never deliver an expired timer or pending Promise on the next request.
            self.reset();
            return Err("CUA evaluation timed out; REPL bindings reset".into());
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(repl: &mut CuaRepl, code: &str) -> String {
        repl.eval(code, Some(3000)).unwrap().value.unwrap()
    }

    #[test]
    fn bindings_targets_and_reset_are_per_connection() {
        let (mut a, mut b) = (CuaRepl::default(), CuaRepl::default());
        a.set_target((Some(8), None)).unwrap();
        b.set_target((None, Some("test-b".into()))).unwrap();
        assert_eq!(
            result(&mut a, "let marker = 25; cua.target().sessionId"),
            "8"
        );
        assert_eq!(
            result(&mut b, "typeof marker + ':' + cua.target().user"),
            "undefined:test-b"
        );
        assert_eq!(result(&mut a, "cua.setTarget('other'); marker + 1"), "26");
        assert_eq!(a.target(), (None, Some("other".into())));
        a.set_target((Some(9), None)).unwrap();
        assert_eq!(result(&mut a, "cua.target().sessionId"), "9");
        b.reset();
        assert_eq!(result(&mut a, "marker"), "25");
        a.reset();
        assert_eq!(
            result(&mut a, "typeof marker + ':' + cua.target().sessionId"),
            "undefined:9"
        );
    }

    #[test]
    fn timeout_recovers_after_loop_timer_and_sleep() {
        let mut repl = CuaRepl::default();
        for code in [
            "while (true) {}",
            "await new Promise(r => setTimeout(r, 5000))",
            "sleep(5000)",
        ] {
            result(&mut repl, "let stale = 1; stale");
            let start = Instant::now();
            let error = repl.eval(code, Some(30)).unwrap_err();
            assert!(error.contains("timed out"), "{error}");
            assert!(start.elapsed() < Duration::from_secs(3));
            assert_eq!(result(&mut repl, "typeof stale"), "undefined");
        }
    }

    #[test]
    fn module_directories_survive_reset_but_do_not_leak() {
        let dir = env::temp_dir().join(format!("cua-modules-{}", rand::random::<u64>()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("cua_fixture.mjs"), "export const n = 42").unwrap();
        fs::write(dir.join("cua_fixture_cjs.js"), "module.exports = 43").unwrap();
        let mut repl = CuaRepl::default();
        repl.add_dir(dir.to_str().unwrap()).unwrap();
        let code = "(await import('cua_fixture')).n + require('cua_fixture_cjs')";
        assert_eq!(result(&mut repl, code), "85");
        repl.reset();
        assert_eq!(result(&mut repl, code), "85");
        assert!(CuaRepl::default().eval(code, Some(3000)).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn end_notification_is_idempotent_per_session() {
        let mut repl = CuaRepl::default();
        assert!(repl.first_end("a", "1"));
        assert!(!repl.first_end("a", "1"));
        assert!(repl.first_end("b", "1"));
        assert!(repl.first_end("a", "2"));
    }
}
