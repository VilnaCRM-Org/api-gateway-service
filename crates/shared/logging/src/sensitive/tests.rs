use super::Sensitive;

#[test]
fn the_debug_form_never_shows_the_value() {
    #[derive(Debug)]
    #[expect(dead_code, reason = "only its Debug form is read")]
    struct Login {
        user: &'static str,
        password: Sensitive<String>,
    }

    let login = Login {
        user: "app",
        password: "hunter2".to_owned().into(),
    };

    assert_eq!(
        format!("{login:?}"),
        "Login { user: \"app\", password: [REDACTED] }"
    );
}

#[test]
fn the_value_is_read_on_purpose_only() {
    assert_eq!(*Sensitive::new(7).expose(), 7);
}
