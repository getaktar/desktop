//! Aktar for Windows: upload files to your own S3-compatible storage from
//! the notification area and get a link on your clipboard.

mod before_upload;
mod bucket;
mod bucket_check;
mod cleanup;
mod capture;
mod capture_tools;
mod captures;
mod clipboard;
mod clipboard_text;
mod cloudflare;
mod cloudflare_setup;
mod command_lanes;
mod commands;
mod copied_link;
mod core;
mod credentials;
mod custom_uploader;
mod deeplink;
mod destination_hooks;
mod destinations;
mod edge;
mod expiry;
mod file_requests;
#[cfg(windows)]
mod explorer_command;
mod folder_upload;
mod gif_maker;
mod history;
mod hotkey;
mod http;
mod i18n;
mod image_metadata;
mod key_claims;
mod library;
mod link_health;
mod image_processing;
#[cfg(target_os = "linux")]
mod linux;
mod local_api;
mod media_processing;
mod mirrors;
mod multipart;
mod outbox;
mod output;
mod package;
mod panel;
mod qr;
mod qr_reader;
mod quick_share;
mod received_check;
mod recording;
mod remote_download;
mod request_webhook;
mod routing;
mod s3_providers;
mod screen_read;
mod upload_providers;
mod sensitive;
mod settings;
mod note;
mod share_once;
mod share_page;
mod sharex;
mod shell;
mod short_keys;
mod short_links;
mod storage;
mod sync;
mod system;
mod thumbnails;
mod transfer;
mod transcripts;
mod trash;
mod text_format;
mod text_reader;
mod tray;
mod updater;
mod video_edit;
mod uploads;
mod util;
mod watched;
mod watermark;
mod widgets;
mod win32;
mod windows;

use tauri::{App, AppHandle, Manager, RunEvent};
use tauri_plugin_deep_link::DeepLinkExt;

use crate::core::Core;
use crate::panel::PanelState;
use crate::windows::AppWindow;

/// Passed by the login item, so a launch at sign-in stays in the tray
/// instead of opening the panel.
const AUTOSTART_FLAG: &str = "--autostart";

/// File Explorer started this copy as the Microsoft Store package's menu
/// handler (see `explorer_command`): it serves that, and exits, instead of
/// running the app. Returns whether it did.
pub fn serve_explorer_command() -> bool {
    #[cfg(windows)]
    if std::env::args().any(|arg| arg == explorer_command::SERVER_FLAG) {
        explorer_command::serve();
        return true;
    }
    false
}

/// The Widgets Board started this copy as the Microsoft Store package's
/// widget provider (see `widgets::provider`): it serves that, and exits,
/// instead of running the app. Returns whether it did.
pub fn serve_widget_provider() -> bool {
    #[cfg(windows)]
    if std::env::args().any(|arg| arg == widgets::provider::SERVER_FLAG) {
        widgets::provider::serve();
        return true;
    }
    false
}

pub fn run() {
    // GTK sends GLib's program name as the window's Wayland app_id, and
    // desktops find the window's icon by looking for a .desktop file of
    // that name. It's the binary's name ("aktar") unless set, while the
    // packages install Aktar.desktop, so KDE's title bar showed a generic
    // icon. On X11 it's also the window class (StartupWMClass=Aktar).
    #[cfg(target_os = "linux")]
    glib::set_prgname(Some("Aktar"));

    let mut builder = tauri::Builder::default();

    // Must come first: a second launch (from the Start menu, or an aktar://
    // link) hands its arguments to the running copy and exits.
    #[cfg(desktop)]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
            // Files from File Explorer's "Upload with Aktar" or "Send to".
            if shell::is_upload(&argv) {
                shell::handle(&core::core(app), &argv, std::path::Path::new(&cwd));
                return;
            }
            // A folder from File Explorer's "Watch with Aktar".
            if shell::is_watch(&argv) {
                shell::handle_watch(&core::core(app), &argv, std::path::Path::new(&cwd));
                return;
            }
            // `aktar --capture` and the like, from a system shortcut.
            if let Some(action) = shell::action(&argv) {
                shell::run_action(&core::core(app), action);
                return;
            }
            // Links are delivered through the deep-link plugin's
            // on_open_url; a plain second launch just shows the panel.
            if !argv.iter().any(|arg| arg.to_ascii_lowercase().starts_with("aktar:")) {
                panel::show(app);
            }
        }));
    }

    let app = builder
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![AUTOSTART_FLAG]),
        ))
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(hotkey::plugin())
        .setup(|app| {
            setup(app)?;
            Ok(())
        })
        .invoke_handler(command_lanes::in_lanes(tauri::generate_handler![
            commands::app_info,
            commands::list_destinations,
            commands::storage_presets,
            commands::local_folder_problem,
            commands::choose_local_folder,
            commands::pcloud_configured,
            commands::pcloud_sign_in,
            commands::bucket_link,
            commands::read_private_key_file,
            commands::pick_watermark_logo,
            commands::watermark_logo,
            commands::fetch_object_preview,
            commands::save_destination,
            commands::has_cloudflare_token,
            commands::saved_short_link_provider,
            commands::short_link_providers,
            commands::test_short_links,
            commands::pick_sharex_configuration,
            sharex::commands::sharex_status,
            sharex::commands::sharex_dismiss_offer,
            sharex::commands::sharex_open_import,
            sharex::commands::sharex_scan,
            sharex::commands::sharex_pick_file,
            sharex::commands::sharex_import,
            custom_uploader::commands::custom_uploader_pick_file,
            custom_uploader::commands::custom_uploader_has_picgo,
            custom_uploader::commands::custom_uploader_scan_picgo,
            custom_uploader::commands::custom_uploader_problem,
            custom_uploader::commands::custom_uploader_prefill,
            commands::short_link_info,
            commands::create_short_link,
            commands::retry_short_link,
            commands::delete_short_link,
            commands::short_link_move_plan,
            commands::check_cloudflare_token,
            commands::test_destination_hook,
            commands::set_destination_shortcut,
            commands::routing_hints,
            commands::replace_upload,
            commands::replace_object,
            commands::remove_destination,
            commands::set_default_destination,
            commands::set_kind_destination,
            commands::open_shortcut_settings,
            commands::test_connection,
            commands::expiry_rules_status,
            commands::set_up_expiry_rules,
            commands::expiry_prefixes_in_use,
            commands::remove_expiry_rules,
            commands::upload_files,
            commands::upload_clipboard,
            commands::capture_screen,
            commands::read_qr_code,
            commands::copy_text_from_screen,
            commands::undo_upload,
            commands::undoable_uploads,
            commands::set_action_shortcut,
            commands::pending_names,
            commands::resolve_name,
            commands::pending_passwords,
            commands::list_requests,
            commands::create_request,
            commands::share_once,
            commands::share_note,
            commands::shared_note,
            commands::take_share_once_request,
            commands::clipboard_text,
            commands::has_virus_total_key,
            commands::set_virus_total_key,
            commands::check_requests,
            commands::close_request,
            commands::extend_request,
            commands::clone_request,
            commands::close_page_link,
            commands::reopen_page_link,
            commands::forget_request,
            commands::resolve_password,
            commands::alt_key_down,
            commands::shift_key_down,
            commands::qr_code,
            commands::copy_qr_image,
            commands::save_qr_image,
            commands::set_rename_shortcut,
            commands::list_jobs,
            commands::retry_job,
            commands::cancel_job,
            commands::dismiss_job,
            commands::list_history,
            commands::recent_uploads,
            sync::commands::sync_status,
            sync::commands::sync_destinations,
            sync::commands::sync_suggest_passphrase,
            sync::commands::sync_passphrase_length,
            sync::commands::sync_inspect,
            sync::commands::sync_start,
            sync::commands::sync_join,
            sync::commands::sync_join_with_grant,
            sync::commands::sync_enter_passphrase,
            sync::commands::sync_now,
            sync::commands::sync_change_passphrase,
            sync::commands::sync_remove_device,
            sync::commands::sync_turn_off,
            sync::commands::sync_reset,
            sync::commands::sync_devices,
            sync::commands::sync_holds,
            library::commands::library_overview,
            library::commands::library_create_group,
            library::commands::library_rename_group,
            library::commands::library_set_tag_color,
            library::commands::library_delete_group,
            library::commands::library_add_members,
            library::commands::library_add_tags,
            library::commands::library_remove_members,
            library::commands::library_set_starred,
            library::commands::library_restore_stars,
            library::commands::library_set_note,
            library::commands::library_search,
            library::commands::bulk_split,
            library::commands::bulk_temporary_links,
            library::commands::bulk_move,
            library::commands::bulk_delete_after,
            library::commands::bulk_delete,
            library::commands::library_copy_to,
            screen_read::commands::screen_read_current,
            screen_read::commands::screen_read_copy,
            screen_read::commands::screen_read_open_link,
            screen_read::commands::screen_read_close,
            screen_read::commands::screen_read_place,
            library::commands::bulk_undo,
            library::commands::bulk_cancel,
            library::commands::bulk_zip,
            library::commands::bulk_gallery_hosts,
            library::commands::bulk_share_gallery,
            library::commands::gallery_set_closed,
            library::commands::gallery_delete,
            library::commands::gallery_link,
            library::commands::gallery_edit_load,
            library::commands::gallery_edit_save,
            library::commands::bucket_move_split,
            library::commands::bucket_move_many,
            library::commands::bucket_temporary_links,
            library::commands::bucket_share_gallery,
            library::commands::library_statistics,
            library::commands::stats_count_bucket,
            library::commands::stats_set_price,
            library::commands::text_index_status,
            library::commands::text_index_older_uploads,
            library::commands::text_index_index_older,
            library::commands::text_index_rebuild,
            library::commands::text_index_clear,
            commands::bucket_thumbnail,
            commands::load_record_thumbnail,
            commands::thumbnail_usage,
            commands::clear_thumbnails,
            commands::thumbnail_cleanup_prefix,
            commands::delete_remote,
            commands::retry_mirror_copies,
            commands::cleanup_scan,
            commands::cleanup_check,
            commands::cleanup_delete,
            commands::trash_list,
            commands::trash_restore_target,
            commands::trash_restore,
            commands::trash_delete,
            commands::remove_from_history,
            commands::list_objects,
            commands::bucket_delete,
            commands::bucket_move,
            commands::bucket_create_folder,
            commands::bucket_presign,
            commands::duplicate_destination,
            commands::create_transfer,
            commands::check_transfer_link,
            commands::open_transfer,
            commands::import_destination,
            commands::open_cloudflare_token_page,
            commands::cloudflare_check_token,
            commands::cloudflare_account,
            commands::cloudflare_create_bucket,
            commands::cloudflare_enable_public_links,
            commands::cloudflare_save_destination,
            edge::commands::edge_open_token_page,
            edge::commands::edge_open_workers_dashboard,
            edge::commands::edge_plan,
            edge::commands::edge_install,
            edge::commands::edge_update,
            edge::commands::edge_remove,
            edge::commands::edge_forget,
            edge::commands::edge_health,
            edge::commands::edge_save_notifications,
            edge::commands::edge_stats,
            edge::commands::edge_take_limited_upload_request,
            edge::commands::edge_upload_limited,
            edge::commands::edge_limited_link,
            edge::commands::edge_record_links,
            edge::commands::edge_close_link,
            edge::commands::edge_long_link,
            edge::commands::set_destination_edge_link,
            edge::commands::set_destination_edge_comments,
            edge::commands::edge_page_feedback,
            edge::commands::edge_set_page_feedback,
            edge::commands::edge_delete_comment,
            edge::commands::edge_setup_option,
            edge::commands::edge_move_targets,
            edge::commands::edge_move_state,
            edge::commands::edge_move_start,
            edge::commands::edge_move_cancel,
            edge::commands::edge_move_stop_reading,
            edge::commands::edge_add_host,
            edge::import_commands::service_import_start,
            edge::import_commands::service_import_cancel,
            edge::import_commands::service_import_unfinished,
            edge::import_commands::service_import_export_map,
            commands::set_destination_expiry,
            commands::set_destination_link,
            commands::record_temporary_link,
            commands::record_preview_link,
            commands::bucket_upload,
            commands::fetch_remote,
            commands::get_settings,
            commands::update_settings,
            commands::capture_tools,
            captures::commands::capture_overlay_info,
            captures::commands::capture_overlay_still,
            captures::commands::capture_overlay_ready,
            captures::commands::capture_overlay_focus,
            captures::commands::capture_overlay_color,
            captures::commands::capture_overlay_finish,
            captures::commands::capture_overlay_repeat,
            captures::commands::capture_overlay_cancel,
            captures::commands::captures_recent,
            captures::commands::capture_info,
            captures::commands::capture_ids,
            captures::commands::capture_thumbnail,
            captures::commands::capture_action,
            captures::commands::capture_edit_record,
            video_edit::commands::video_editor_load,
            video_edit::commands::video_editor_frames,
            video_edit::commands::video_editor_waveform,
            video_edit::commands::video_editor_save,
            video_edit::commands::video_editor_cancel,
            video_edit::commands::record_convert_to_gif,
            recording::tools::commands::recording_webcam_moved,
            recording::tools::commands::recording_cameras,
            captures::commands::editor_load,
            captures::commands::editor_original,
            captures::commands::capture_image,
            captures::commands::editor_save,
            captures::commands::captures_combine,
            captures::commands::captures_combine_preview,
            bucket_check::check_bucket,
            bucket_check::bucket_add_abort_rule,
            link_health::link_health_overview,
            link_health::check_links_now,
            link_health::link_health_forget,
            link_health::link_health_ignore,
            captures::commands::editor_layer,
            captures::commands::editor_split,
            captures::commands::pin_menu,
            captures::commands::quick_access_list,
            captures::commands::quick_access_dismiss,
            captures::commands::quick_access_place,
            captures::commands::capture_drag,
            captures::commands::capture_scroll_start,
            captures::commands::capture_scroll_info,
            captures::commands::capture_scroll_preview,
            captures::commands::capture_scroll_set,
            captures::commands::capture_scroll_finish,
            captures::commands::steps_state,
            captures::commands::steps_start,
            captures::commands::steps_request_finish,
            captures::commands::steps_take_finish_request,
            captures::commands::steps_remove,
            captures::commands::steps_move,
            captures::commands::steps_caption,
            captures::commands::steps_edit,
            captures::commands::steps_capture,
            captures::commands::steps_discard,
            captures::commands::steps_finish,
            recording::commands::recording_options,
            recording::commands::recording_set,
            recording::commands::recording_status,
            recording::commands::recording_action,
            recording::commands::recording_toggle,
            transcripts::commands::transcripts_state,
            transcripts::commands::transcripts_set_enabled,
            transcripts::commands::transcripts_cancel_download,
            transcripts::commands::transcripts_remove_model,
            transcripts::commands::transcripts_transcribe,
            transcripts::commands::transcripts_cancel,
            transcripts::commands::transcript_read,
            transcripts::commands::transcript_save_as,
            transcripts::commands::transcript_save,
            transcripts::commands::transcript_export,
            transcripts::commands::transcript_remove,
            sensitive::sensitive_request,
            sensitive::sensitive_preview,
            sensitive::sensitive_resolve,
            commands::set_shortcut,
            commands::set_shortcut_paused,
            commands::set_language,
            commands::get_launch_at_login,
            commands::set_launch_at_login,
            commands::local_api_state,
            commands::set_local_api_enabled,
            commands::set_local_api_port,
            commands::regenerate_api_token,
            commands::create_api_token,
            commands::revoke_api_token,
            commands::api_access_log,
            commands::clear_api_access_log,
            commands::set_keep_api_access_log,
            commands::export_api_access_log,
            commands::copy_text,
            commands::copy_secret,
            commands::clear_clipboard_if,
            commands::open_url,
            commands::open_window,
            commands::close_window,
            commands::show_panel,
            commands::finish_onboarding,
            commands::hide_panel,
            commands::set_panel_showing_dialog,
            commands::set_panel_height,
            commands::quit_app,
            commands::update_status,
            commands::check_for_updates,
            commands::install_update,
            commands::watched_folders,
            commands::check_watch_folder,
            commands::add_watched_folder,
            commands::add_screenshots_folder,
            commands::save_watched_folder,
            commands::remove_watched_folder,
            commands::reset_watched_folder,
            commands::set_watched_folder_enabled,
            commands::confirm_watched_batch,
            commands::confirm_watched_deletions,
            commands::upload_watched_pending,
            commands::retry_watched_failed,
            commands::pause_watching,
            commands::resume_watching,
            commands::set_watch_pause_conditions,
            commands::test_watch_hook,
            commands::pick_watch_script,
            commands::check_webhook_url,
            commands::show_folder,
            commands::take_settings_request,
            commands::take_library_reveal,
        ]))
        .build(tauri::generate_context!());
    let app = match app {
        Ok(app) => app,
        // Setup failed, e.g. the history database is locked or damaged.
        Err(error) => {
            system::show_fatal_error(&t!("Aktar couldn’t start. {0}", error));
            std::process::exit(1);
        }
    };
    app.run(|_app, event| {
        // Closing the last window must not quit: Aktar lives in the
        // notification area. Only an explicit exit (Quit) gets through.
        if let RunEvent::ExitRequested { api, code: None, .. } = event {
            api.prevent_exit();
        }
    });
}

fn setup(app: &mut App) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle().clone();
    // The system language until settings are loaded, so an error opening
    // them still comes out translated.
    i18n::apply(None);
    let core = Core::new(&handle)?;
    app.manage(core.clone());
    // An SFTP destination's first connection keeps the server's key
    // (trust on first use, see storage::sftp).
    let host_key_core = core.clone();
    storage::sftp::set_host_key_listener(move |id, endpoint, key| {
        let mut learned = false;
        host_key_core.destinations.modify(id, |destination| {
            // Not for a destination pointed at another server since.
            if destination.ssh_host_key.is_none() && destination.endpoint.trim() == endpoint {
                destination.ssh_host_key = Some(key.to_string());
                learned = true;
            }
        });
        if learned {
            host_key_core.notify(crate::core::events::DESTINATIONS_CHANGED);
        }
    });
    app.manage(PanelState::default());

    let settings = core.settings.get();
    i18n::apply(settings.language.as_deref());
    clipboard::remove_leftovers();
    shell::register_context_menu();

    // The panel is created the first time it's shown (see panel.rs), or
    // now when Keep the Panel Ready is on.
    if settings.keep_panel_ready {
        panel::prepare(&handle);
    }
    tray::create(&handle)?;
    tray::follow_taskbar_theme(&handle);
    for (shortcut, message) in hotkey::register(&handle, &settings) {
        // Taken by another app since it was set: without this, the shortcut
        // would just seem broken.
        uploads::show_notification(&core, &shortcut.title(), &message);
    }
    local_api::start(&core);
    updater::schedule(&core);
    expiry::schedule_sweep(&core);
    trash::schedule(&core);
    mirrors::resume(&core);
    library::purge_at_launch(&core);
    sync::schedule(&core);
    library::text_index::start(&core);
    transcripts::start(&core);
    multipart::clean_up(&core);
    watched::start(&core);
    // Uploads whose link was copied before Aktar last quit go on, and
    // uploads waiting for the network go when it's back.
    uploads::restore_outbox(&core);
    quick_share::watch_network(&core);
    file_requests::schedule(&core);
    // "Keep captures for" (docs/capture-editor.md in the Mac repo).
    captures::schedule_cleanup(&core);
    // Link health (docs/checks-and-extras.md, part 2): once a day.
    link_health::schedule(&core);
    // Aktar Edge's events, as notifications (the Mac repo's
    // docs/aktar-edge.md, E1): at start and every 15 minutes.
    edge::events::schedule(&core);
    // Edge clean-ups an earlier run couldn't finish (docs/aktar-edge.md,
    // "Pending clean-ups").
    edge::cleanups::resume(&core);
    // Widgets (docs/checks-and-extras.md, part 6): the Store package only.
    widgets::start(&core);

    // The installer registers aktar:// for installed builds; a dev build
    // registers itself so links can be tested.
    #[cfg(all(debug_assertions, windows))]
    let _ = app.deep_link().register_all();
    // The .deb declares aktar:// in its desktop file. An AppImage has no
    // installer, so it registers itself (and its current path) each launch.
    #[cfg(target_os = "linux")]
    if std::env::var_os("APPIMAGE").is_some() || cfg!(debug_assertions) {
        let _ = app.deep_link().register_all();
    }

    let launch_links = app.deep_link().get_current().ok().flatten().unwrap_or_default();
    for link in &launch_links {
        deeplink::handle(&core, link.as_str(), true);
    }
    let link_core = core.clone();
    app.deep_link().on_open_url(move |event| {
        let launched = deeplink::is_launch_link(&link_core);
        for link in event.urls() {
            deeplink::handle(&link_core, link.as_str(), launched);
        }
    });

    // Tray icons land in the hidden overflow by default, so a launch the
    // user started gets something visible: Welcome the first time, the
    // upload panel afterwards. Launches at sign-in stay quiet.
    let autostarted = std::env::args().any(|arg| arg == AUTOSTART_FLAG) || package::launched_at_sign_in();
    // Started by File Explorer's "Upload with Aktar" or "Send to": upload
    // and stay in the tray, like the shortcut does. "Watch with Aktar"
    // opens Settings instead.
    let args: Vec<String> = std::env::args().collect();
    let action = shell::action(&args);
    let explorer_upload = shell::is_upload(&args) || shell::is_watch(&args) || action.is_some();
    let cwd = std::env::current_dir().unwrap_or_default();
    if shell::is_upload(&args) {
        shell::handle(&core, &args, &cwd);
    } else if shell::is_watch(&args) {
        shell::handle_watch(&core, &args, &cwd);
    } else if let Some(action) = action {
        shell::run_action(&core, action);
    }
    // Restarted by an update installed while the user was away.
    let after_update = settings.quiet_next_launch;
    if after_update {
        core.settings.update(|settings| settings.quiet_next_launch = false);
    }
    if !autostarted && !after_update && !explorer_upload && launch_links.is_empty() {
        if core.destinations.all().is_empty() {
            windows::open(&handle, AppWindow::Onboarding);
        } else {
            panel::show(&handle);
        }
    }
    Ok(())
}

/// Quits for real, installing an update downloaded in the background first.
pub fn quit(app: &AppHandle) {
    let core = crate::core::core(app);
    if updater::install_pending_on_quit(&core) {
        return;
    }
    clipboard::release();
    app.exit(0);
}
