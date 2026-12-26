//! likh Live's speaker echo control: takes the assistant's own voice out of
//! the mic, so a call through speakers stays two-way. Everything is in
//! [`echo`]; likh-voice taps its speaker callback and cleans its mic with it.

pub mod echo;
