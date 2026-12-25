//! The steps that make a dependency fail.

use cucumber::given;
use health_check_domain::Dependency;

use crate::world::AppWorld;

#[given("the cache is not working")]
fn cache_is_not_working(world: &mut AppWorld) {
    world.fail(Dependency::Cache);
}

#[given("the database is not available")]
fn database_is_not_available(world: &mut AppWorld) {
    world.fail(Dependency::Database);
}

/// The service has no message queue. The scenario belongs to the file of the template, which stays as
/// it is, and shows that a failing probe of that dependency would be reported.
#[given("the message broker is not available")]
fn message_broker_is_not_available(world: &mut AppWorld) {
    world.fail(Dependency::MessageBroker);
}

#[given("Kafka is not available")]
fn kafka_is_not_available(world: &mut AppWorld) {
    world.fail(Dependency::Kafka);
}
