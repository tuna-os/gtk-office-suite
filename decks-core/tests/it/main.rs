//! The ordinary decks-core integration tests, linked into one binary: each
//! separate file in `tests/` is its own statically linked executable, and a
//! change to the crate relinks every one of them (#3295). Add a new test as a
//! module here. Give it its own file in `tests/` only if it needs its own
//! process or global state, or something selects it by name.

mod charts_round_trip;
mod connectors;
mod controller_property;
mod empty_paragraphs;
mod exact_sizes;
mod field_runs;
mod fill_alpha;
mod freeform;
mod glow;
mod group_transform;
mod hidden_master_slide_number;
mod hidden_slides;
mod hostile_packages;
mod layouts_round_trip;
mod leading_blank_paragraphs;
mod line_breaks;
mod line_dash;
mod line_spacing;
mod master_groups;
mod master_pictures;
mod master_rules;
mod master_view;
mod neutral_runs;
mod odp_impress_deck;
mod odp_master_prompts;
mod odp_page_fields;
mod odp_tables;
mod odp_text_size;
mod notes_round_trip;
mod ops_property;
mod package_consistency;
mod pptx_media;
mod precedence_resolver;
mod preset_adjustments;
mod property;
mod rich_text;
mod run_highlight;
mod run_baseline;
mod run_caps;
mod run_letter_spacing;
mod slide_backgrounds;
mod slide_size;
mod smartart;
mod snapshot_fidelity;
mod svg_and_color_maps;
mod table_cells;
mod table_spans;
mod template_round_trip;
mod text_columns;
mod text_frames;
mod text_links;
mod text_turn;
mod text_wrap;
mod theme_inheritance;
mod trailing_blank_paragraphs;
mod unreadable_slides;
