use super::*;

fn statement(sql: &str) -> Prepared {
    Prepared::new(sql, vec![Oid(20)])
}

fn texts(memory: &StatementMemory) -> Vec<String> {
    memory
        .recalled()
        .iter()
        .map(|known| known.sql.to_string())
        .collect()
}

#[test]
fn an_empty_memory_recalls_nothing() {
    let memory = StatementMemory::new(3);

    assert_eq!(memory.recalled(), Vec::<Prepared>::new());
}

#[test]
fn statements_are_recalled_oldest_first_with_their_parameter_types() {
    let memory = StatementMemory::new(3);
    memory.remember([statement("a"), Prepared::new("b", vec![Oid(25), Oid(2950)])]);

    assert_eq!(
        memory.recalled(),
        vec![statement("a"), Prepared::new("b", vec![Oid(25), Oid(2950)])]
    );
}

#[test]
fn a_memory_keeps_exactly_its_capacity_and_forgets_the_oldest_beyond_it() {
    let memory = StatementMemory::new(3);
    memory.remember([statement("a"), statement("b"), statement("c")]);
    assert_eq!(texts(&memory), ["a", "b", "c"]);

    memory.remember([statement("d")]);

    assert_eq!(texts(&memory), ["b", "c", "d"]);
}

#[test]
fn a_statement_remembered_again_is_kept_once_as_the_most_recent() {
    let memory = StatementMemory::new(3);
    memory.remember([statement("a"), statement("b"), statement("c")]);

    memory.remember([Prepared::new("a", vec![Oid(23)]), statement("d")]);

    assert_eq!(texts(&memory), ["c", "a", "d"]);
    assert_eq!(
        memory.recalled().get(1),
        Some(&Prepared::new("a", vec![Oid(23)])),
        "the types of the latest preparation are kept"
    );
}

#[test]
fn a_forgotten_statement_is_no_longer_recalled_and_the_others_keep_their_order() {
    let memory = StatementMemory::new(3);
    memory.remember([statement("a"), statement("b"), statement("c")]);

    memory.forget("b");
    memory.forget("unknown");

    assert_eq!(texts(&memory), ["a", "c"]);
}
