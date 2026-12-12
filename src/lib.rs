//! RTKbase-rs : configure un récepteur UM980 en station de base, lit son flux RTCM3
//! et le envoie à un caster NTRIP (mode source, NTRIP v1 `SOURCE` ou v2 `POST`).

pub mod config;
pub mod nmea;
pub mod ntrip;
pub mod receiver;
pub mod rtcm;
pub mod serial;
pub mod status;
pub mod um980;
pub mod web;
