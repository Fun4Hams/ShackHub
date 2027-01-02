// SPDX-License-Identifier: GPL-3.0-or-later
//! Platform-independent core of ShackHub.
//!
//! No I/O lives here: the crate holds the configuration model, the state
//! store and the control logic (jog decoding, acceleration, curves,
//! takeover), so it can be unit-tested and reused on other platforms.

pub mod antenna_genius;
pub mod antenna_lock;
pub mod antenna_switch;
pub mod audio;
pub mod commands;
pub mod config;
pub mod curve;
pub mod cw;
pub mod cw_keyer;
pub mod cw_skimmer;
mod cw_words;
pub mod default_panel;
pub mod demod;
pub mod dxcluster;
pub mod encoder;
pub mod engine;
pub mod expr;
pub mod formula;
pub mod ft8;
pub mod ft8_bands;
pub mod ft8_qso;
pub mod hackrf;
pub mod icom;
pub mod kenwood;
pub mod logger;
pub mod midi;
pub mod noise;
pub mod panel;
pub mod panel_edit;
pub mod piece;
pub mod profile_edit;
pub mod pskreporter;
pub mod qso;
pub mod receiver_antenna;
pub mod recorder;
pub mod rigctl;
pub mod rigctld_server;
pub mod rotctl;
pub mod rtl_tcp;
pub mod rtty;
pub mod rtty_skimmer;
pub mod skimmer;
pub mod spectrum;
pub mod starter;
pub mod state;
pub mod streamdeck;
pub mod switch_box;
pub mod tci;
pub mod wavelog;
pub mod worked;
pub mod xtouch;
