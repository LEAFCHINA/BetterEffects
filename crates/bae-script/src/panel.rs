//! Project operations available to installed web panels. Never route a page's
//! JSON to the menu dispatcher, an agent tool, or a script entry point.

use crate::ProjectAccess;
use bae_model::{CommandError, DynCommand, PrimPath, Stage, Time, Transaction};
use serde::Deserialize;
use serde_json::{Value as Json, json};
use std::sync::Arc;

#[cfg(test)]
mod tests;

/// Every built-in command has an explicit decision. Unknown commands are
/// refused; the registry test reports the ones still needing a review.
pub fn classify(id: &str) -> Option<Result<(), &'static str>> {
    Some(match id {
        "attr.bake_expression"
        | "attr.clear"
        | "attr.constrain"
        | "attr.set"
        | "attr.set_animated"
        | "attr.set_at"
        | "attr.set_expression"
        | "attr.set_expressions"
        | "attr.set_many"
        | "camera.create_orbit_null"
        | "camera.create_stereo_rig"
        | "camera.set_settings"
        | "comp.create"
        | "comp.create_from_items"
        | "comp.crop"
        | "comp.insert_time"
        | "comp.lift_work_area"
        | "comp.set_poster_time"
        | "comp.set_settings"
        | "comp.set_switch"
        | "comp.set_work_area"
        | "comp.trim_to_work_area"
        | "content.delete"
        | "content.duplicate"
        | "content.reorder"
        | "effect.apply"
        | "effect.duplicate"
        | "effect.remove"
        | "effect.remove_all"
        | "effect.reorder"
        | "effect.reset"
        | "effect.set_enabled"
        | "effect.set_masks"
        | "folder.create"
        | "item.delete"
        | "item.duplicate"
        | "item.move"
        | "key.delete"
        | "key.ease"
        | "key.edit"
        | "key.exponential_scale"
        | "key.move"
        | "key.paste"
        | "key.paste_many"
        | "key.remove"
        | "key.reverse"
        | "key.set"
        | "key.set_interpolation"
        | "layer.apply_scene_edits"
        | "layer.auto_orient"
        | "layer.create"
        | "layer.create_3d_instance"
        | "layer.create_many"
        | "layer.delete"
        | "layer.duplicate"
        | "layer.freeze_frame"
        | "layer.freeze_on_last_frame"
        | "layer.null_controllers"
        | "layer.precompose"
        | "layer.reorder"
        | "layer.replace_source"
        | "layer.sequence"
        | "layer.set_attr"
        | "layer.set_name"
        | "layer.set_parent"
        | "layer.set_track_matte"
        | "layer.shift_time"
        | "layer.slip"
        | "layer.solo_only"
        | "layer.split"
        | "layer.styles"
        | "layer.time_remap"
        | "layer.time_reverse"
        | "layer.time_stretch"
        | "layer.trim"
        | "layer.unprecompose"
        | "light.control_with_camera"
        | "light.set_settings"
        | "marker.add"
        | "marker.delete"
        | "marker.edit"
        | "marker.lock"
        | "marker.move"
        | "marker.update_from_source"
        | "mask.create"
        | "path.delete_vertex"
        | "path.edit_whole"
        | "path.insert_vertex"
        | "path.set_vertices"
        | "shape.add"
        | "shape.add_dash"
        | "shape.add_item"
        | "shape.convert_to_path"
        | "shape.group"
        | "shape.remove_dash"
        | "shape.set_paint"
        | "shape.ungroup"
        | "solid.set_settings"
        | "spline.set_points"
        | "text.add_selector"
        | "text.animate"
        | "text.convert_kind"
        | "text.convert_orientation"
        | "text.create"
        | "text.create_animator"
        | "text.create_masks"
        | "text.create_shapes"
        | "text.per_character_3d"
        | "text.remove_animators"
        | "text.set_box"
        | "text.set_path"
        | "text.set_style"
        | "text.set_text"
        | "transform.separate_dimensions" => Ok(()),
        "script.run" => Err("A script may request resources outside panel permissions"),
        "ae.import"
        | "ai.import"
        | "asset.relink"
        | "asset.set_file"
        | "asset.set_files"
        | "audio.create_amplitude_layer"
        | "data.create_keyframes"
        | "effect.apply_preset"
        | "essential.replace_media"
        | "footage.interpret"
        | "item.import"
        | "item.import_photoshop"
        | "item.import_replace_usage"
        | "item.new"
        | "item.reload_files"
        | "item.reload_photoshop"
        | "item.replace_file"
        | "item.set_proxy"
        | "item.set_proxy_enabled"
        | "layer.add_artwork"
        | "layer.create_mesh"
        | "layer.create_shapes_from_vector"
        | "layer.paste_artwork"
        | "layer.set_model_clip"
        | "package.collect"
        | "package.pack"
        | "package.scan"
        | "package.unpack"
        | "roto.freeze"
        | "vision.delete_unused_fills"
        | "vision.fill_layer"
        | "vision.reference_frame" => Err("Requires files, footage, a proxy or a render"),
        "layer.convert_to_editable_text" | "text.paste_formatting" => {
            Err("May supply fonts, text documents or other resources")
        }
        "content.paste"
        | "effect.paste"
        | "item.paste"
        | "item.set_metadata"
        | "layer.paste"
        | "prim.create"
        | "prim.set_references"
        | "project.set_settings" => Err("Can import arbitrary attributes or serialized state"),
        "project.solids_folder" => Err("Changes the project-wide destination of new solids"),
        "opinion.move"
        | "opinion.move_up"
        | "proposal.accept"
        | "proposal.reject"
        | "proposal.use_proposed"
        | "sublayer.create"
        | "sublayer.merge"
        | "sublayer.set_edit_target"
        | "version.revert" => Err("Changes edit authority, versions or the layer stack"),
        "effect.renumber_params"
        | "essential.add"
        | "essential.add_comment"
        | "essential.add_group"
        | "essential.move"
        | "essential.remove"
        | "essential.rename"
        | "light.create_environment_background"
        | "tracker.apply" => Err("Requires unrestricted property, effect or expression access"),
        "camera_tracker.attach"
        | "camera_tracker.record"
        | "mask.auto_trace"
        | "paint.add_stroke"
        | "paint.extend_stroke"
        | "paint.set_span"
        | "puppet.add_pin"
        | "puppet.delete_pins"
        | "puppet.set_mesh"
        | "roto.span"
        | "roto.stroke"
        | "tracker.add_point"
        | "tracker.configure"
        | "tracker.create"
        | "tracker.record"
        | "tracker.record_stabilization"
        | "tracker.reset" => Err("May carry external tracking, brush or mask data"),
        "item.consolidate"
        | "item.reduce"
        | "item.remove_unused"
        | "item.replace_usage"
        | "item.replace_with_precomp"
        | "prim.delete"
        | "prim.move"
        | "prim.rename" => Err("Project-wide cleanup or low-level model operations"),
        _ => return None,
    })
}

// Nested structs can also deserialize from a positional array. Check the
// exact object form at every level that carries a property, value or script.
// Use the very same schema as script reads. Unknown attributes, file
// references, raw text documents and model-level ids are never writable.
fn admitted(def: &bae_model::schema::AttrDef, value: Option<&Json>, expression: bool) -> bool {
    use bae_model::ValueType as T;
    let kind = match def.value_type {
        T::Float => "float",
        T::Int => "int",
        T::Vec2 => "vec2",
        T::Vec3 => "vec3",
        T::FloatList => "float_list",
        T::Color => "color",
        T::Bool => "bool",
        T::Bezier => "bezier",
        T::Enum => "enum",
        T::TextDocument => return expression && def.name == "text:source" && value.is_none(),
        T::Time if def.animatable => "time",
        _ => return false,
    };
    if let Some(value) = value {
        if def.value_type == T::Float && value["type"] == "int" {
            return true;
        }
        if def.value_type == T::Enum
            && !value["value"]
                .as_str()
                .is_some_and(|s| def.options.contains(&s))
        {
            return false;
        }
        return value["type"] == kind;
    }
    true
}

fn allowed(
    stage: &Stage,
    path: &Json,
    attr: &Json,
    value: Option<&Json>,
    expression: bool,
) -> bool {
    let Some(attr) = attr.as_str() else {
        return false;
    };
    if ["file:", "proxy", "font", "extension:", "ae:"]
        .iter()
        .any(|name| attr.contains(name))
        || matches!(
            attr,
            "locked" | "kind" | "operator" | "selector_type" | "markers_locked"
        )
    {
        return false;
    }
    let Some(path) = path.as_str().and_then(|s| PrimPath::new(s).ok()) else {
        return false;
    };
    let Some(view) = stage.prim(&path) else {
        return false;
    };
    let Some(kind) = view.prim_type() else {
        return false;
    };
    if kind != &bae_model::PrimType::LAYER && stage.layer_of(&path).is_none() {
        return false;
    }
    if let Some(def) = bae_model::schema::attr_def(kind, attr) {
        return admitted(def, value, expression);
    }
    // Effect parameters use their actual type (including animated-only
    // values). No LUT path, file handle or opaque effect blob passes here.
    if kind == &bae_model::PrimType::EFFECT && bae_model::effect::param_id(attr).is_some() {
        let Some(spec) = view.attr(attr) else {
            return false;
        };
        let Some(v) = spec
            .value
            .as_ref()
            .or_else(|| spec.keyframes.values().next().map(|k| &k.value))
        else {
            return false;
        };
        let expected = match v {
            bae_model::Value::Float(_) => "float",
            bae_model::Value::Int(_) => "int",
            bae_model::Value::Bool(_) => "bool",
            bae_model::Value::Vec2(_) => "vec2",
            bae_model::Value::Vec3(_) => "vec3",
            bae_model::Value::Color(_) => "color",
            _ => return false,
        };
        return value
            .is_none_or(|v| v["type"] == expected || (expected == "float" && v["type"] == "int"));
    }
    false
}

fn all(list: &Json, valid: impl Fn(&Json) -> bool) -> bool {
    list.as_array().is_some_and(|items| items.iter().all(valid))
}

// Font names go through the ordinary family / PostScript lookup. No path,
// file extension, URL, encoded data or positional style struct is a face.
fn face(fields: &Json) -> bool {
    let Some(fields) = fields.as_object() else {
        return false;
    };
    fields.iter().all(|(key, value)| match key.as_str() {
        "font" => {
            value.is_null()
                || value.as_str().is_some_and(|s| {
                    let name = s.trim();
                    !name.is_empty()
                        && name.len() <= 255
                        && !name.starts_with(['.', '~'])
                        && !name.contains(['/', '\\', ':'])
                        && !name.chars().any(char::is_control)
                        && !name.rsplit_once('.').is_some_and(|(_, ext)| {
                            matches!(
                                ext.to_ascii_lowercase().as_str(),
                                "ttf"
                                    | "otf"
                                    | "ttc"
                                    | "woff"
                                    | "woff2"
                                    | "dfont"
                                    | "otc"
                                    | "pfa"
                                    | "pfb"
                                    | "pfm"
                                    | "cube"
                                    | "3dl"
                                    | "icc"
                                    | "icm"
                            )
                        })
                })
        }
        "font_size" | "font_weight" => value.is_null() || value.is_number(),
        "font_axes" => true,
        _ => !key.starts_with("font") && !matches!(key.as_str(), "bytes" | "data" | "file"),
    })
}

fn check(stage: &Stage, id: &str, cmd: &dyn DynCommand, params: &Json) -> Result<(), String> {
    crate::host::check_command(id, cmd, params)?;
    classify(id).ok_or("command unavailable to panels")??;
    if cmd.info().owner.is_some() || cmd.info().id != id {
        return Err("only built-in model commands are available".into());
    }
    // serde also decodes a struct from a positional array. Check precisely
    // the object representation that we inspected, including nested edits.
    if !params.is_object()
        || [
            bae_model::BY_ITSELF,
            bae_model::PREVIEW,
            bae_model::UNDO_GROUP,
            bae_model::UNDO_LABEL,
        ]
        .iter()
        .any(|key| params.get(*key).is_some())
    {
        return Err("expected command parameters without host controls".into());
    }
    let expression = matches!(id, "attr.set_expression" | "attr.set_expressions");
    let property = |edit: &Json| allowed(stage, &edit["path"], &edit["attr"], None, expression);
    let editable = |edit: &Json, value: &Json| {
        allowed(stage, &edit["path"], &edit["attr"], Some(value), false)
    };
    let paste = |item: &Json| {
        item["expression"].is_null()
            && property(item)
            && all(&item["keys"], |key| {
                editable(item, &key["keyframe"]["value"])
            })
    };
    let valid = match id {
        "attr.set_expression" => property(params),
        "attr.set_expressions" => all(&params["items"], property),
        "attr.bake_expression" => all(&params["items"], |item| {
            property(item) && all(&item["keys"], |key| editable(item, &key["value"]))
        }),
        "layer.null_controllers" => all(&params["points"], property),
        "text.create" | "text.set_style" => {
            face(params) && (params["style"].is_null() || face(&params["style"]))
        }
        "attr.set" | "attr.set_at" => editable(params, &params["value"]),
        "key.set" => editable(params, &params["keyframe"]["value"]),
        "attr.constrain" => all(&params["paths"], |path| {
            allowed(stage, path, &params["attr"], None, false)
        }),
        "attr.clear" | "attr.set_animated" | "key.remove" => property(params),
        "key.delete"
        | "key.ease"
        | "key.move"
        | "key.reverse"
        | "key.exponential_scale"
        | "key.set_interpolation" => all(&params["keys"], property),
        "key.edit" => all(&params["edits"], |edit| {
            property(&edit["key"])
                && (edit["value"].is_null() || editable(&edit["key"], &edit["value"]))
        }),
        "key.paste" => paste(params),
        "key.paste_many" => all(&params["items"], paste),
        "layer.slip" => params.get("keys").is_none() || all(&params["keys"], property),
        "layer.styles" => matches!(
            params["operation"].as_str(),
            Some("add" | "remove" | "show_all" | "remove_all" | "convert")
        ),
        "content.duplicate" if params.get("edits").is_none() => true,
        "content.duplicate" | "attr.set_many" => {
            all(&params["edits"], |edit| editable(edit, &edit["value"]))
        }
        "layer.set_attr" => {
            matches!(
                params["attr"].as_str(),
                Some(
                    "enabled"
                        | "solo"
                        | "shy"
                        | "audio_enabled"
                        | "effects_enabled"
                        | "motion_blur"
                        | "guide"
                )
            ) && params["value"]["type"] == "bool"
                && params.get("sampling").is_none()
        }
        _ => true,
    };
    if !valid {
        return Err("property unavailable to panels".into());
    }
    Ok(())
}

/// A batch can only be constructed after every command has passed inspection.
#[derive(Clone)]
pub struct Batch(Vec<(Arc<dyn DynCommand>, Json)>);

impl Batch {
    /// Run in the document's single guarded transaction, propagating errors
    /// so that even earlier successful steps are rolled back.
    pub fn run(self, tx: &mut Transaction<'_>) -> Result<Json, CommandError> {
        self.0
            .into_iter()
            .map(|(command, params)| command.run_json(tx, params))
            .collect::<Result<Vec<_>, _>>()
            .map(Json::Array)
    }
}

/// Access to the open document, never to the shell's menu or file handlers.
pub trait Host {
    /// Resolve an id in the document registry.
    fn command(&self, id: &str) -> Option<Arc<dyn DynCommand>>;
    /// What is currently visible, including when viewing a saved version.
    fn stage(&self) -> &Stage;
    /// Read one prim from that stage.
    fn prim(&self, params: Json) -> Result<Json, String>;
    /// One undo step, subject to the document's current write restrictions.
    fn apply(&mut self, label: &str, batch: Batch) -> Result<Json, String>;
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    id: String,
    params: Json,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    Run {
        steps: Vec<Step>,
    },
    Query {
        name: String,
        #[serde(default)]
        params: Json,
    },
}

/// Validate drag steps exactly as for a normal batch.
pub fn drag_batch(host: &impl Host, project: ProjectAccess, steps: Json) -> Result<Batch, String> {
    if project != ProjectAccess::Write {
        return Err("project write permission required".into());
    }
    commands(
        host,
        serde_json::from_value(steps).map_err(|e| e.to_string())?,
    )
}

fn commands(host: &impl Host, steps: Vec<Step>) -> Result<Batch, String> {
    if steps.is_empty() || steps.len() > 4096 {
        return Err("expected 1 to 4096 commands".into());
    }
    let mut batch = Vec::with_capacity(steps.len());
    for Step { id, params } in steps {
        let cmd = host.command(&id).ok_or("unknown command")?;
        check(host.stage(), &id, &*cmd, &params)?;
        batch.push((cmd, params));
    }
    Ok(Batch(batch))
}

/// The host supplies the installed grants and title independently of the
/// request, after checking that the calling view is still current.
pub fn dispatch(
    host: &mut impl Host,
    project: ProjectAccess,
    render: bool,
    label: &str,
    request: Json,
    selection: impl FnOnce() -> Json,
) -> Result<Json, String> {
    if project == ProjectAccess::None {
        return Err("project read permission required".into());
    }
    match serde_json::from_value(request).map_err(|e| e.to_string())? {
        Request::Run { steps } => {
            if project != ProjectAccess::Write {
                return Err("project write permission required".into());
            }
            let batch = commands(host, steps)?;
            host.apply(label, batch)
        }
        Request::Query { name, params } => {
            use bae_motion::query;
            match name.as_str() {
                "selection.get" => Ok(selection()),
                "comp.list" => Ok(json!(query::comps(host.stage()))),
                "comp.get" | "camera.get" => {
                    let path: PrimPath = serde_json::from_value(params["comp"].clone())
                        .map_err(|e| e.to_string())?;
                    let c = query::comp_info(host.stage(), &path).ok_or("unknown composition")?;
                    if name == "camera.get" {
                        return camera(host.stage(), &path, at(&params)?);
                    }
                    Ok(json!({
                        "path":path, "name":c.name, "width":c.width, "height":c.height,
                        "pixel_aspect":c.pixel_aspect, "frame_rate":c.frame_rate,
                        "duration":c.duration, "work_area":c.work_area, "bg_color":c.bg_color,
                        "display_start":c.display_start
                    }))
                }
                "property.get" => {
                    get_property(host.stage(), &mut bae_anim::Evaluator::new(), &params)
                }
                "properties.get" => {
                    let items = params["items"]
                        .as_array()
                        .filter(|v| (1..=512).contains(&v.len()))
                        .ok_or("properties.get limit is 1–512 items")?;
                    let mut eval = bae_anim::Evaluator::new();
                    items
                        .iter()
                        .map(|p| get_property(host.stage(), &mut eval, p))
                        .collect::<Result<Vec<_>, _>>()
                        .map(Json::Array)
                }
                "comp.layers" => {
                    let path = serde_json::from_value(params["comp"].clone())
                        .map_err(|e| e.to_string())?;
                    query::comp_info(host.stage(), &path).ok_or("unknown composition")?;
                    Ok(json!(query::comp_layers(host.stage(), &path)))
                }
                "prim.get" => {
                    let mut prim = host.prim(params)?;
                    filenames(&mut prim, false);
                    Ok(prim)
                }
                "render.frame" if !render => Err("render permission required".into()),
                _ => Err("unknown panel query".into()),
            }
        }
    }
}

fn get_property(
    stage: &Stage,
    eval: &mut bae_anim::Evaluator,
    params: &Json,
) -> Result<Json, String> {
    let path = params["path"]
        .as_str()
        .and_then(|p| PrimPath::new(p).ok())
        .ok_or("invalid path")?;
    let attr = params["attr"]
        .as_str()
        .filter(|a| !a.starts_with("extension:") && *a != "ae:xmpPacket")
        .ok_or("property unavailable to panels")?;
    let view = stage.prim(&path).ok_or("unknown prim")?;
    let time = at(params)?;
    let value = eval
        .evaluate_attribute(stage, &path, attr, time)
        .map_err(|e| e.to_string())?;
    let mut answer = json!({"value":value, "raw":view.attr(attr),
        "key_time":bae_motion::query::to_key_time(stage, &path, time)});
    filenames(&mut answer, file_attribute(attr));
    Ok(answer)
}

fn at(params: &Json) -> Result<Time, String> {
    params["time"]
        .as_i64()
        .filter(|t| t.unsigned_abs() < (1 << 53))
        .map(Time)
        .ok_or_else(|| "expected integer flicks".into())
}

fn camera(stage: &Stage, path: &PrimPath, time: Time) -> Result<Json, String> {
    let c = bae_anim::evaluate_comp(stage, path, time).map_err(|e| e.to_string())?;
    let layer = c.camera.and_then(|i| c.layers.get(i));
    let (world, z) = layer
        .and_then(|l| l.camera)
        .or(c.default_camera)
        .map(|s| (s.world_matrix, s.zoom))
        .unwrap_or_else(|| bae_anim::default_camera(c.width, c.height, c.pixel_aspect));
    let view = world.inverse();
    if !view.is_finite() {
        return Err("singular camera".into());
    }
    Ok(json!({
        "layer":layer.map(|l| &l.path),
        "position":world.w_axis.truncate().to_array(), "view":view.to_cols_array(),
        "projection":[z,0,0, 0,z,0, f64::from(c.width)/2.0,f64::from(c.height)/2.0,1]
    }))
}

fn file_attribute(name: &str) -> bool {
    name.starts_with("file:")
        || name.starts_with("proxy")
        || name.starts_with("font")
        || name.starts_with("param:")
}

// Only the copy returned to a panel. Proxies are assets too. Fonts can be
// nested in text runs and keyframes, and a string effect parameter can be a
// LUT. Never resolve a path, even when it came from another OS.
fn filenames(value: &mut Json, file: bool) {
    match value {
        Json::String(s) if file => {
            if let Some(i) = s.rfind(['/', '\\']) {
                s.drain(..=i);
            }
        }
        Json::Array(items) => {
            for item in items {
                filenames(item, file);
            }
        }
        Json::Object(fields) => {
            fields.retain(|name, _| !name.starts_with("extension:") && name != "ae:xmpPacket");
            let file = match fields.get("type").and_then(Json::as_str) {
                Some("prim_ref" | "asset_ref" | "bytes") => return,
                Some("text_document") => false,
                _ => file,
            };
            for (name, child) in fields {
                let path = file_attribute(name);
                filenames(
                    child,
                    path || (file
                        && !matches!(name.as_str(), "source" | "expression" | "overrides")),
                );
            }
        }
        _ => {}
    }
}
