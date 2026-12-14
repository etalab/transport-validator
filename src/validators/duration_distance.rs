use crate::custom_rules;
use crate::issues::{Issue, IssueType, Severity};
use geo::{Distance as _, Haversine};
use gtfs_structures::RouteType::*;
use itertools::Itertools;

fn distance_and_times(
    departure: &gtfs_structures::StopTime,
    arrival: &gtfs_structures::StopTime,
) -> Option<(f64, u32, u32)> {
    match (
        arrival.arrival_time,
        departure.departure_time,
        departure.stop.longitude,
        departure.stop.latitude,
        arrival.stop.longitude,
        arrival.stop.latitude,
    ) {
        (Some(arrival), Some(departure), Some(d_lon), Some(d_lat), Some(a_lon), Some(a_lat)) => {
            let dep_point = geo::Point::new(d_lon, d_lat);
            let arr_point = geo::Point::new(a_lon, a_lat);
            let distance = Haversine.distance(dep_point, arr_point);

            Some((distance, departure, arrival))
        }
        _ => None,
    }
}

fn max_speed(
    route_type: gtfs_structures::RouteType,
    custom_rules: &custom_rules::CustomRules,
) -> f64 {
    // Speeds are in km/h for convenience
    (match route_type {
        Tramway => custom_rules.max_tramway_speed.unwrap_or(100.0),
        Subway => custom_rules.max_subway_speed.unwrap_or(140.0),
        Rail => custom_rules.max_rail_speed.unwrap_or(320.0),
        Bus => custom_rules.max_bus_speed.unwrap_or(120.0),
        Ferry => custom_rules.max_ferry_speed.unwrap_or(90.0), // https://en.wikipedia.org/wiki/List_of_HSC_ferry_routes
        CableCar => custom_rules.max_cable_car_speed.unwrap_or(30.0),
        Gondola => custom_rules.max_gondola_speed.unwrap_or(45.0), // https://fr.wikipedia.org/wiki/Vanoise_Express
        Funicular => custom_rules.max_funicular_speed.unwrap_or(40.0),
        Coach => custom_rules.max_coach_speed.unwrap_or(120.0),
        Air => custom_rules.max_air_speed.unwrap_or(1_000.0),
        Taxi => custom_rules.max_taxi_speed.unwrap_or(50.0),
        Other(_) => custom_rules.max_other_speed.unwrap_or(120.0), // We suppose it’s a bus if it is invalid
    }) / 3.6 // convert in m/s
}

fn validate_speeds(
    gtfs: &gtfs_structures::Gtfs,
    custom_rules: &custom_rules::CustomRules,
) -> Result<Vec<Issue>, gtfs_structures::Error> {
    let mut issues_by_stops_and_type = std::collections::HashMap::new();

    for trip in gtfs.trips.values() {
        let route = gtfs.get_route(&trip.route_id)?;
        for (departure, arrival) in trip.stop_times.iter().tuple_windows() {
            if let Some((distance, departure_time, arrival_time)) =
                distance_and_times(departure, arrival)
            {
                let duration = f64::from(arrival_time) - f64::from(departure_time);
                let issue_kind = if distance < 10.0 {
                    Some((
                        Severity::Information,
                        IssueType::CloseStops,
                        format!("distance between the stops is {:.0} meter(s)", distance),
                    ))
                // Some timetable are rounded to the minute. For short distances this can result in a null duration
                // If stops are more than 500m appart, they should need at least a minute
                } else if duration == 0.0 && distance > 500.0 {
                    // Only format trip details when we actually keep the example.
                    Some((Severity::Warning, IssueType::NullDuration, String::new()))
                } else if duration > 0.0
                    && distance / duration > max_speed(route.route_type, custom_rules)
                {
                    Some((
                        Severity::Information,
                        IssueType::ExcessiveSpeed,
                        format!(
                            "computed speed between the stops is {:.2} km/h ({:.0} m travelled in {:.0} seconds)",
                            distance / duration * 3.6,
                            distance,
                            duration
                        ),
                    ))
                } else if duration < 0.0 {
                    Some((
                        Severity::Warning,
                        IssueType::NegativeTravelTime,
                        format!("duration is {} seconds", duration),
                    ))
                } else if distance / duration < 0.1 {
                    Some((
                        Severity::Information,
                        IssueType::Slow,
                        format!(
                            "computed speed between the stops is {:.2} km/h ({:.0} m travelled in {:.0} seconds)",
                            distance / duration * 3.6,
                            distance,
                            duration
                        ),
                    ))
                } else {
                    None
                };

                // we want to limit the number of duplicate, we we don't want an issue for all the trip between A&B
                // we group all the issue by stops (and issue type)
                if let Some((severity, issue_type, details)) = issue_kind {
                    // Group both directions without copying stop IDs for each trip.
                    let (a, b) = if departure.stop.id < arrival.stop.id {
                        (&departure.stop.id, &arrival.stop.id)
                    } else {
                        (&arrival.stop.id, &departure.stop.id)
                    };
                    let make_issue = || {
                        let mut issue = Issue::new_with_obj(severity, issue_type, &*departure.stop)
                            .add_related_object(&*arrival.stop);
                        issue.details = Some(if issue_type == IssueType::NullDuration {
                            format!(
                                "travel duration is null, but there are {distance:.0} meters between the stops. \
                                 Example: trip_id {}, departure at stop_sequence {} and arrival at stop_sequence {} \
                                 both at {:02}:{:02}:{:02}",
                                trip.id,
                                departure.stop_sequence,
                                arrival.stop_sequence,
                                departure_time / 3600,
                                departure_time / 60 % 60,
                                departure_time % 60
                            )
                        } else {
                            details.clone()
                        });
                        issue
                    };
                    let (example_id, issue) = issues_by_stops_and_type
                        .entry((a, b, issue_type, severity))
                        .or_insert_with(|| (&trip.id, make_issue()));

                    // Trip iteration is unordered. Keep the first matching segment of the
                    // lowest trip ID, including its direction, and retain all related routes.
                    if issue_type == IssueType::NullDuration && &trip.id < *example_id {
                        let mut replacement = make_issue();
                        replacement
                            .related_objects
                            .extend(issue.related_objects.drain(1..));
                        *issue = replacement;
                        *example_id = &trip.id;
                    }

                    // In the past, we added each individual "trip" here, but it led to overly large
                    // payloads due to the cardinality of trips (https://github.com/etalab/transport-validator/issues/101).
                    // We now just refer to the corresponding route, and make sure the route is only added once.
                    //
                    // Because the number of routes is usually low on tested datasets, we just search if the route is already
                    // there. Alternatively we could move to using a "set" here to optimize search time, if needed.
                    let any_related = issue.related_objects.iter().any(|i| {
                        (i.id == route.id)
                            && (i.object_type == Some(gtfs_structures::ObjectType::Route))
                    });
                    if !any_related {
                        issue.push_related_object(route);
                    }
                }
            }
        }
    }

    Ok(issues_by_stops_and_type
        .into_values()
        .map(|(_, issue)| issue)
        .collect())
}

pub fn validate(
    gtfs: &gtfs_structures::Gtfs,
    custom_rules: &custom_rules::CustomRules,
) -> Vec<Issue> {
    validate_speeds(gtfs, custom_rules).unwrap_or_else(|e| {
        vec![Issue::new(
            Severity::Fatal,
            IssueType::InvalidReference,
            &format!("{}", e),
        )]
    })
}

#[test]
fn test() {
    let gtfs = gtfs_structures::Gtfs::new("test_data/duration_distance").unwrap();

    let custom_rules = custom_rules::CustomRules {
        ..Default::default()
    };

    let mut issues = validate(&gtfs, &custom_rules);
    issues.sort_by_key(|a| a.issue_type);

    assert_eq!(5, issues.len());

    assert_eq!(IssueType::Slow, issues[0].issue_type);
    assert_eq!("near1", issues[0].object_id);
    assert_eq!(String::from("near2"), issues[0].related_objects[0].id);
    assert_eq!(Some(String::from("Near1")), issues[0].object_name);

    assert_eq!(IssueType::ExcessiveSpeed, issues[1].issue_type);
    assert_eq!("near1", issues[1].object_id);
    assert_eq!(String::from("null"), issues[1].related_objects[0].id);
    assert_eq!(Some(String::from("Near1")), issues[1].object_name);

    assert_eq!(IssueType::NegativeTravelTime, issues[2].issue_type);
    assert_eq!("near1", issues[2].object_id);
    assert_eq!(String::from("near2"), issues[2].related_objects[0].id);
    assert_eq!(Some(String::from("Near1")), issues[2].object_name);

    assert_eq!(IssueType::CloseStops, issues[3].issue_type);
    assert_eq!("close1", issues[3].object_id);
    assert_eq!(String::from("close2"), issues[3].related_objects[0].id);
    assert_eq!(Some(String::from("Close 1")), issues[3].object_name);

    assert_eq!(IssueType::NullDuration, issues[4].issue_type);
    assert_eq!("near1", issues[4].object_id);
    assert_eq!(String::from("null"), issues[4].related_objects[0].id);
    assert_eq!(Some(String::from("Near1")), issues[4].object_name);

    let custom_rules = custom_rules::CustomRules {
        max_bus_speed: Some(1_000_000.0),
        ..Default::default()
    };
    let issues = validate(&gtfs, &custom_rules);
    assert_eq!(
        0,
        issues
            .iter()
            .filter(|issue| issue.issue_type == IssueType::ExcessiveSpeed)
            .count()
    );
}

#[test]
fn test_optimisation_route_trips() {
    use std::collections::BTreeSet;
    let gtfs = gtfs_structures::Gtfs::new("test_data/optimisation_route_trips").unwrap();
    let custom_rules = custom_rules::CustomRules {
        ..Default::default()
    };

    let mut issues = validate(&gtfs, &custom_rules);

    assert_eq!(1, issues.len());
    // irrelevant to the test, but this acts as a guard in case someone modifies the fixtures
    assert_eq!(IssueType::CloseStops, issues[0].issue_type);

    // the routes order (for objects with index 1 and 2) is apparently non deterministic, for some
    // reason, so we sort the array to get a stable order and avoid random test failures
    issues[0].related_objects.sort_by(|a, b| a.id.cmp(&b.id));

    assert_eq!(3, issues[0].related_objects.len());

    // we would normally find N trips here, but we optimised the payload by
    // referring only to the parent route, and making sure each route appears only once.
    let ids: BTreeSet<_> = issues[0]
        .related_objects
        .iter()
        .map(|r| r.id.as_str())
        .collect();
    assert_eq!(ids, BTreeSet::from(["stop002", "route2", "route1"]));
}

#[test]
fn test_null_duration_example() {
    let mut gtfs = gtfs_structures::Gtfs::new("test_data/duration_distance").unwrap();

    // A second offending trip runs in the opposite direction after midnight.
    let mut route = gtfs.routes["route1"].clone();
    route.id = "route2".into();
    let mut trip = gtfs.trips["null_duration"].clone();
    trip.id = "night".into();
    trip.route_id = route.id.clone();
    trip.stop_times.reverse();
    let time = 25 * 3600 + 2 * 60 + 3;
    trip.stop_times[0].stop_sequence = 7;
    trip.stop_times[0].arrival_time = Some(time - 120);
    trip.stop_times[0].departure_time = Some(time);
    trip.stop_times[1].stop_sequence = 12;
    trip.stop_times[1].arrival_time = Some(time);
    trip.stop_times[1].departure_time = Some(time + 60);
    gtfs.routes.insert(route.id.clone(), route);
    gtfs.trips.insert(trip.id.clone(), trip);

    let issues = validate(&gtfs, &Default::default());
    let issue = issues
        .iter()
        .filter(|i| i.issue_type == IssueType::NullDuration)
        .exactly_one()
        .unwrap();
    assert_eq!(Severity::Warning, issue.severity);
    assert_eq!(
        issue.details.as_deref(),
        Some(
            "travel duration is null, but there are 5430975 meters between the stops. Example: trip_id night, departure at stop_sequence 7 and arrival at stop_sequence 12 both at 25:02:03"
        )
    );
    assert_eq!("null", issue.object_id);
    assert_eq!("near1", issue.related_objects[0].id);
    let mut routes = issue.related_objects[1..]
        .iter()
        .map(|r| r.id.as_str())
        .collect_vec();
    routes.sort_unstable();
    assert_eq!(routes, ["route1", "route2"]);
}
