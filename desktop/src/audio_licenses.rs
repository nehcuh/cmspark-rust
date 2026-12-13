//! Keep release bundles and the offline --licenses command byte-identical.
pub(crate) const NOTICES: &str = include_str!("../whisper-licenses.txt");
pub(crate) const PORTABLE: &str = concat!(
    "\nopus-pure\n\n",
    include_str!("../licenses/opus-pure/LICENSE"),
    "\n",
    include_str!("../licenses/opus-pure/ATTRIBUTION.md"),
    "\ncpal and dasp_sample\n\n",
    include_str!("../licenses/cpal/LICENSE"),
    "\nalsa (Linux only)\n\n",
    include_str!("../licenses/alsa/LICENSE-MIT"),
    "\nalsa-sys (Linux only)\n\n",
    include_str!("../licenses/alsa-sys/LICENSE"),
);
