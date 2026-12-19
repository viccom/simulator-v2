use std::time::{Duration, Instant};

use simulator::fins::config::{validate_maps as validate_fins, FinsArea, FinsMap, FinsType};
use simulator::melsec::config::{
    validate_maps as validate_melsec, MelsecDevice, MelsecMap, MelsecType,
};
use simulator::s7::config::{validate_maps as validate_s7, S7Area, S7Map, S7Type};
use simulator::s7ppi::config::{validate_maps as validate_ppi, PpiArea, PpiMap, PpiType};

const DEVICES: usize = 1000;
const POINTS_PER_DEVICE: usize = 100;

fn s7_maps() -> Vec<S7Map> {
    let mut maps = Vec::with_capacity(DEVICES * POINTS_PER_DEVICE);
    for device in 0..DEVICES {
        for point in 0..POINTS_PER_DEVICE {
            maps.push(S7Map {
                point: format!("dev_{device:05}.p{point:04}"),
                area: S7Area::Db,
                db: (device + 1) as u16,
                byte: (point * 4) as u32,
                bit: None,
                ty: if point % 4 == 0 {
                    S7Type::U16
                } else {
                    S7Type::F32
                },
            });
        }
    }
    maps
}

#[test]
fn validates_100k_s7_mappings_under_five_seconds() {
    let maps = s7_maps();
    let started = Instant::now();
    validate_s7(&maps).unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "s7 validate_maps took {elapsed:?} for 100k points (limit 5s)"
    );

    // Same DB: an f32 at byte 0 overlaps a u16 at byte 2.
    let overlap = vec![
        S7Map {
            point: "a".into(),
            area: S7Area::Db,
            db: 1,
            byte: 0,
            bit: None,
            ty: S7Type::F32,
        },
        S7Map {
            point: "b".into(),
            area: S7Area::Db,
            db: 1,
            byte: 2,
            bit: None,
            ty: S7Type::U16,
        },
    ];
    let error = validate_s7(&overlap).expect_err("overlap must be rejected");
    assert!(error.contains("overlap"), "{error}");

    // Two bits of the same byte are distinct and must be accepted.
    let bits = vec![
        S7Map {
            point: "x".into(),
            area: S7Area::Mk,
            db: 0,
            byte: 0,
            bit: Some(1),
            ty: S7Type::Bool,
        },
        S7Map {
            point: "y".into(),
            area: S7Area::Mk,
            db: 0,
            byte: 0,
            bit: Some(2),
            ty: S7Type::Bool,
        },
    ];
    validate_s7(&bits).expect("distinct bits of one byte do not overlap");
}

#[test]
fn validates_100k_melsec_mappings_under_five_seconds() {
    let mut maps = Vec::with_capacity(DEVICES * POINTS_PER_DEVICE);
    for device in 0..DEVICES {
        for point in 0..POINTS_PER_DEVICE {
            let index = device * POINTS_PER_DEVICE + point;
            maps.push(MelsecMap {
                point: format!("dev_{device:05}.p{point:04}"),
                device: MelsecDevice::D,
                address: (index * 2) as u32,
                ty: if point % 4 == 0 {
                    MelsecType::U16
                } else {
                    MelsecType::F32
                },
            });
        }
    }
    let started = Instant::now();
    validate_melsec(&maps).unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "melsec validate_maps took {elapsed:?} for 100k points (limit 5s)"
    );

    let overlap = vec![
        MelsecMap {
            point: "a".into(),
            device: MelsecDevice::D,
            address: 0,
            ty: MelsecType::F32,
        },
        MelsecMap {
            point: "b".into(),
            device: MelsecDevice::D,
            address: 1,
            ty: MelsecType::U16,
        },
    ];
    let error = validate_melsec(&overlap).expect_err("overlap must be rejected");
    assert!(error.contains("overlap"), "{error}");
}

#[test]
fn validates_fins_mappings_under_five_seconds() {
    let mut total = Duration::ZERO;
    for node in 0..5 {
        let mut maps = Vec::with_capacity(20_000);
        let mut dm = 0u16;
        let mut cio = 0u16;
        for device in 0..200 {
            for point in 0..100 {
                let index = node * 20_000 + device * 100 + point;
                let ty = if point % 4 == 0 {
                    FinsType::U16
                } else {
                    FinsType::F32
                };
                let cost = if ty == FinsType::F32 { 2 } else { 1 };
                let (area, address) = if dm + cost <= 32_768 {
                    let address = dm;
                    dm += cost;
                    (FinsArea::DM, address)
                } else {
                    let address = cio;
                    cio += cost;
                    (FinsArea::CIO, address)
                };
                maps.push(FinsMap {
                    point: format!("dev_{index:05}.p{point:04}"),
                    area,
                    address,
                    bit: None,
                    ty,
                });
            }
        }
        let started = Instant::now();
        validate_fins(&maps).unwrap();
        total += started.elapsed();
    }
    assert!(
        total < Duration::from_secs(5),
        "fins validate_maps took {total:?} for 5 x 20k points (limit 5s)"
    );

    let overlap = vec![
        FinsMap {
            point: "a".into(),
            area: FinsArea::DM,
            address: 10,
            bit: None,
            ty: FinsType::U16,
        },
        FinsMap {
            point: "b".into(),
            area: FinsArea::DM,
            address: 10,
            bit: None,
            ty: FinsType::U16,
        },
    ];
    let error = validate_fins(&overlap).expect_err("overlap must be rejected");
    assert!(error.contains("overlap"), "{error}");
}

#[test]
fn validates_16k_ppi_mappings_under_five_seconds() {
    let mut maps = Vec::with_capacity(16_000);
    for device in 0..160 {
        for point in 0..100 {
            let index = device * 100 + point;
            maps.push(PpiMap {
                point: format!("dev_{device:05}.p{point:04}"),
                area: PpiArea::V,
                byte: (index * 4) as u32,
                bit: None,
                ty: if point % 4 == 0 {
                    PpiType::U16
                } else {
                    PpiType::F32
                },
            });
        }
    }
    let started = Instant::now();
    validate_ppi(&maps).unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "s7ppi validate_maps took {elapsed:?} for 16k points (limit 5s)"
    );

    let overlap = vec![
        PpiMap {
            point: "a".into(),
            area: PpiArea::V,
            byte: 0,
            bit: None,
            ty: PpiType::F32,
        },
        PpiMap {
            point: "b".into(),
            area: PpiArea::V,
            byte: 2,
            bit: None,
            ty: PpiType::U16,
        },
    ];
    let error = validate_ppi(&overlap).expect_err("overlap must be rejected");
    assert!(error.contains("overlap"), "{error}");
}
