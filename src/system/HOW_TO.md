# Reset button - HOW TO

## Feature

```toml
sdk-firmware = { path = "...", features = ["system-reset-button", "chip-esp32s3"] }
```

Combine with `wifi-provisioning` to reset stored Wi-Fi credentials from a button gesture.

## What this module does and does not do

`ResetButton` only recognizes gestures on a GPIO the firmware already configured (pin, pull,
active level); it owns no peripheral and wires nothing by default. `GPIO0`/BOOT is a common
choice because it is already broken out on most dev boards, but it is entirely a firmware
decision:

```rust
use esp_hal::gpio::{Input, InputConfig, Level, Pull};
use sdk_firmware::system::{ResetButton, ResetButtonConfig, ResetEvent};

let input = Input::new(peripherals.GPIO0, InputConfig::default().with_pull(Pull::Up));
let mut button = ResetButton::new(input, ResetButtonConfig::default());

match button.watch().await {
    ResetEvent::LongPress(_) => { /* factory reset */ }
    ResetEvent::ShortPress(_) => { /* app-defined, e.g. ignore */ }
    ResetEvent::MultiplePress(_) => { /* app-defined, e.g. also factory reset */ }
}
```

Detection is interrupt-driven (`wait_for_*_edge`), so an idle button costs no CPU time; software
debounce and gesture timing run only while the pin is actually toggling.

`ResetButtonConfig::default()` uses a 30 ms debounce, a 5 s long-press threshold, a 3 s short-press
threshold, and a 3-click multiple-press streak within a 1.5 s window. A hold between the short and
long thresholds is a dead zone: it produces no event and clears any in-progress multiple-press
streak, so an ambiguous medium hold can never be misread as a click. Override only the fields that
need to change:

```rust
let config = ResetButtonConfig {
    long_press_threshold: embassy_time::Duration::from_secs(8),
    ..ResetButtonConfig::default()
};
```

## Choosing what a gesture resets

Nothing is erased automatically. Implement `ResetAction` for whatever the application wants a
gesture to reset, then run the list that matches the `ResetEvent` received. The SDK ships
ready-made actions for its own storage collections; enable `system-reset-button` alongside
`wifi-provisioning` and/or `storage-records` to use them:

```rust
use sdk_firmware::storage::{KvStoreResetAction, RecordTableResetAction, SnapshotStoreResetAction, WifiCredentialsResetAction};
use sdk_firmware::system::{ResetAction, execute_reset_actions};

let mut wifi_reset = WifiCredentialsResetAction::new(&mut credential_store);
let mut settings_reset = KvStoreResetAction::new("settings", &mut settings);
let mut users_reset = RecordTableResetAction::new("users", &mut users);
let mut state_reset = SnapshotStoreResetAction::new("state", &mut state);
let mut actions: [&mut dyn ResetAction; 4] =
    [&mut wifi_reset, &mut settings_reset, &mut users_reset, &mut state_reset];

if let ResetEvent::LongPress(_) = button.watch().await {
    execute_reset_actions(&mut actions);
}
```

Each wrapper takes a `name` (except `WifiCredentialsResetAction`, which only ever wraps
`wifi_cred`) used to identify it in a returned `ResetActionError`; nothing is cleared unless it is
explicitly listed. Custom application state uses the same `ResetAction` trait directly.

## Feedback during a hold

The SDK draws or logs nothing while the button is held: the application decides whether to show a
countdown, blink a LED, or stay silent. Use `progress` instead of `watch` to observe intermediate
ticks:

```rust
use sdk_firmware::system::ResetProgress;

loop {
    match button.progress(embassy_time::Duration::from_millis(200)).await {
        ResetProgress::Holding { elapsed, threshold } => { /* update a display countdown */ }
        ResetProgress::Triggered(event) => break event,
        ResetProgress::Released => {}
    };
}
```

## Reboot

Reboot after a reset is enabled by default with a 10 s delay, giving the application time to show
a warning before the board restarts:

```rust
use sdk_firmware::system::{RebootConfig, reboot_after_delay};

execute_reset_actions(&mut actions);
reboot_after_delay(&RebootConfig::default()).await; // waits 10s, then reboots
```

Set `RebootConfig { enabled: false, .. }` to skip the automatic reboot entirely. To show a
countdown during the delay, do not call `reboot_after_delay`: await the application's own ticks
against `RebootConfig::delay` and call `esp_hal::system::software_reset()` directly once ready — or
use `run_reset_sequence` below, which does exactly that and also reports progress through the
action list.

## Full example: multi-action reset with a progress screen

`run_reset_sequence` is the building block for a reset screen: it runs the action list, then waits
out the reboot delay, calling an `on_stage` callback at every step. The SDK never draws anything
itself — the callback is where the application decides what a progress bar, a per-step message, or
an icon/GIF looks like, using whatever display/media modules it already has (here,
`display-ssd1306-mono` text mode; swap in `media-gif`/`GraphicsAdapter` the same way to show an
icon instead of text).

```rust
use sdk_firmware::display::ssd1306_mono::{TextDisplay, write_center};
use sdk_firmware::storage::{KvStoreResetAction, WifiCredentialsResetAction};
use sdk_firmware::system::{RebootConfig, ResetAction, ResetStage, run_reset_sequence};

async fn factory_reset(
    display: &mut TextDisplay,
    credential_store: &mut sdk_firmware::storage::CredentialStore<'_, '_>,
    settings: &mut sdk_firmware::storage::KvStore<'_, '_>,
) {
    let mut wifi_reset = WifiCredentialsResetAction::new(credential_store);
    let mut settings_reset = KvStoreResetAction::new("settings", settings);
    let mut actions: [&mut dyn ResetAction; 2] = [&mut wifi_reset, &mut settings_reset];

    run_reset_sequence(
        &mut actions,
        &RebootConfig::default(),
        embassy_time::Duration::from_millis(200),
        |stage| match stage {
            ResetStage::RunningAction { index, total, name } => {
                // e.g. "Resetting 1/2: wifi_credentials" — swap in an icon/GIF frame per `name`
                // instead of text if the firmware has one for that action.
                write_center(display, 3, "Resetting...");
                write_center(display, 4, name);
                let remaining = total - index;
                write_center(display, 6, &format_remaining(remaining));
            }
            ResetStage::ActionFailed { name, .. } => {
                write_center(display, 4, "failed, continuing");
                let _ = name; // log/report as needed
            }
            ResetStage::WaitingForReboot { remaining, total } => {
                // A shrinking progress bar or a "Rebooting in 7s" countdown both read `remaining`
                // out of `total` the same way.
                write_center(display, 3, "Rebooting in");
                write_center(display, 4, &format_seconds(remaining));
            }
            ResetStage::Rebooting => {
                write_center(display, 3, "Rebooting...");
            }
        },
    )
    .await;
}
```

Because `on_stage` is a plain closure, it can also branch on `ResetStage::RunningAction { name, .. }`
to play a specific GIF via [`crate::media::gif::animate`] for one action (e.g. a Wi-Fi icon while
`wifi_credentials` runs) and fall back to a generic spinner/text for the rest — the sequencing and
remaining-action count always come from the SDK, only the rendering choice is the application's.
