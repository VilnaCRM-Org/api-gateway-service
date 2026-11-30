use iam_domain::{ContainerState, PodLister as _};
use rstest::rstest;

use super::{StaticPodLister, StaticPodsError};

#[tokio::test]
async fn named_and_unnamed_entries_are_listed_as_running_pods() {
    let lister =
        StaticPodLister::parse("gw-1=127.0.0.1:9090, gw-2=[::1]:9091 ,10.0.0.3:9092").unwrap();

    let pods = lister.list().await.unwrap();

    assert_eq!(pods.len(), 3);
    assert_eq!(pods[0].name(), "gw-1");
    assert_eq!(pods[0].address(), Some("127.0.0.1"));
    assert_eq!(pods[0].port(), 9090);
    assert_eq!(pods[1].address(), Some("::1"));
    assert_eq!(pods[2].name(), "10.0.0.3:9092");
    assert!(
        pods.iter()
            .all(|pod| pod.gateway() == ContainerState::Running)
    );
}

#[rstest]
#[case("")]
#[case(" , ")]
fn a_setting_without_a_pod_is_refused(#[case] text: &str) {
    assert_eq!(
        StaticPodLister::parse(text).unwrap_err(),
        StaticPodsError::Empty
    );
}

#[rstest]
#[case("gateway")]
#[case("gw=host")]
#[case("gw=host:notaport")]
#[case("gw=host:0")]
#[case("gw=:9090")]
#[case("=host:9090")]
#[case("gw=host:70000")]
fn a_malformed_entry_is_refused_naming_it(#[case] text: &str) {
    let error = StaticPodLister::parse(text).unwrap_err();

    assert_eq!(error, StaticPodsError::Entry(text.to_owned()));
    assert!(error.to_string().contains(text));
}
