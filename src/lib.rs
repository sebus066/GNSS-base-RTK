//! GNSS-base-RTK : configure un récepteur UM980 en station de base, lit son flux RTCM3
//! et le envoie à un caster NTRIP (mode source, NTRIP v1 `SOURCE` ou v2 `POST`).

pub mod bits;
pub mod config;
pub mod driver;
pub mod ephemeris;
pub mod gnss;
pub mod gnss_time;
pub mod lg290p;
pub mod mosaic;
pub mod msm;
pub mod nmea;
pub mod ntrip;
pub mod receiver;
pub mod recorder;
pub mod rinex;
pub mod rtcm;
pub mod serial;
pub mod simulate;
pub mod status;
pub mod um980;
pub mod web;
pub mod zed;
