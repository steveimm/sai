use crate::sandbox::{Sandbox, text};

#[test]
fn update_beside_an_option_is_a_prompt() {
    let sandbox = Sandbox::new("update", |_, _| text("Hello."));
    // Nothing listens on port 1, so nothing is installed.
    let output = sandbox.command(&["-m", "mock/m", "update"]).env("SAI_RELEASES", "http://127.0.0.1:1").output().unwrap();
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("The interface needs a terminal."), "{error}");
}
