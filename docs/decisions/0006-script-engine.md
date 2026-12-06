# ADR 0006 — Lua scripts on rust-lua, one thread per script

Status: accepted (2026-12-03, issue #6)

Scripts are Lua 5.5, run by `rust-lua` 2.0: pure Rust without `unsafe`, with a memory limit and an interrupt handle.
`crates/rx-script` is the contract for everything scriptable. It knows neither egui nor `rx-camera`'s I/O;
`rx.frame` (#9) does use the `rx-camera` frame type and the pure algorithms in `rx-data`.

**Threads.** A Lua state is not `Send`, so each script has its own thread and state. Scripts reach the application only
through `HostRequest`s on a channel. The host answers when it can, from any thread, and only the script thread waits.
Requests carry plain `HostValue`s plus an optional typed payload (e.g. `Arc<Frame>`), never Lua values.

**Bindings yield to a driver.** rust-lua 2.0 does not give Rust closures access to the Lua state: called directly, a
binding could not read a table, create userdata or call a Lua function. So scripts run as a coroutine. A binding yields
to a Rust loop (`ScriptCtx::call_function`) that owns the state, runs the binding and resumes the script. The scripts' own
coroutines pass these yields on (`prelude.lua`). Consequences:

- Bindings do not work where Lua forbids a yield: `table.sort` comparators, `string.gsub` callbacks, finalizers.
  Functions that do not need the state can be registered with `Registry::native` and work everywhere (`rx.log`).
- Bindings call Lua functions with `ScriptCtx::call_function`, not `Function::call`.
- If rust-lua later passes the state to closures, the driver can go without changing any module.

**Stopping** must not depend on the script. The interrupt is an ordinary Lua error, so `pcall`, `xpcall` and
`coroutine.resume`/`close` raise it again once the script is to stop. Long calls inside the string library (a pathological
pattern) cannot be interrupted, and neither can a permission gate that waits for the user.

**Sandbox.** `io`, `os` and `package` are not opened (`os` has only `exit`, which ends the script, not the process);
`dofile`, `loadfile` and all of `debug` except `traceback` are removed. Everything else a script can reach goes through a
binding, and a binding with a `Capability` asks the `PermissionGate` first.

**Events** are handled one at a time, while the script sleeps and after its main chunk returned, not during a host
request. The thread ends when nothing holds a `KeepAlive`. Queues are bounded: a script that falls behind loses events, a
host that does not read output slows the script down.
