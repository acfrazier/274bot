"""Seed-driven Rustdoc inventory collection for nav_clippy."""

from __future__ import annotations

from typing import Any

from .rustdoc import (
    InventoryError,
    Rustdoc,
    is_public,
    item_declared_type,
    item_payload,
    normalize_kind,
    record_lint_kind,
    rustdoc_kind,
    stable_value,
)
from .spec import LINT_NAMES, SEEDS


class SeedCollector:
    def __init__(
        self, docs: dict[str, Rustdoc], extra_seed_paths: tuple[str, ...] = ()
    ) -> None:
        self.docs = docs
        seed_paths = [seed for crate_seeds in SEEDS.values() for seed in crate_seeds]
        seed_paths.extend(extra_seed_paths)
        self.seed_paths = tuple(tuple(seed.split("::")) for seed in seed_paths)
        self.records: dict[tuple[str, str, str], dict[str, Any]] = {}
        self.visited_modules: set[tuple[str, str, tuple[str, ...]]] = set()
        self.visited_items: set[tuple[str, str, tuple[str, ...]]] = set()
        self.seed_item_ids: dict[str, set[tuple[str, str]]] = {
            kind: set() for kind in (*LINT_NAMES, "value")
        }
        self.value_type_ids: dict[str, set[tuple[str, str]]] = {}
        self.value_declared_types: dict[str, Any] = {}
        self.external_aliases: dict[tuple[str, str], dict[str, str]] = {}
        self.visited_alias_modules: set[tuple[str, str, tuple[str, ...]]] = set()

    def referenced_type_ids(self, value: Any) -> set[str]:
        found: set[str] = set()
        if isinstance(value, dict):
            resolved_path = value.get("resolved_path")
            if isinstance(resolved_path, dict) and resolved_path.get("id") is not None:
                found.add(str(resolved_path["id"]))
            # Rustdoc trait bounds use Path directly, without resolved_path.
            if isinstance(value.get("path"), str) and value.get("id") is not None:
                found.add(str(value["id"]))
            for nested in value.values():
                found.update(self.referenced_type_ids(nested))
        elif isinstance(value, list):
            for nested in value:
                found.update(self.referenced_type_ids(nested))
        return found

    def resolve_type_ids(self, doc: Rustdoc, value: Any) -> set[tuple[str, str]]:
        resolved_ids: set[tuple[str, str]] = set()
        for referenced_id in self.referenced_type_ids(value):
            target_doc, target_id, _, _ = self.resolve_target(doc, referenced_id)
            if target_doc is not None and target_id is not None:
                resolved_ids.add((target_doc.crate_name, target_id))
            else:
                resolved_ids.add((doc.crate_name, referenced_id))
        return resolved_ids

    def record_value_type_ids(
        self,
        path: str,
        doc: Rustdoc,
        item: dict[str, Any],
        raw_kind: str,
    ) -> None:
        declared = item_declared_type(item, raw_kind)
        if declared is None:
            return
        self.value_declared_types[path] = stable_value(declared)
        resolved_ids = self.resolve_type_ids(doc, declared)
        if resolved_ids:
            self.value_type_ids[path] = resolved_ids

    def add(
        self,
        path: tuple[str, ...],
        raw_kind: str,
        item: dict[str, Any] | None,
        doc: Rustdoc | None = None,
    ) -> None:
        kind = normalize_kind(raw_kind)
        if kind is None:
            raise InventoryError(f"unclassified public item {path}: Rustdoc kind {raw_kind!r}")
        rendered = "::".join(path)
        record: dict[str, Any] = {
            "path": rendered,
            "kind": kind,
            "rustdoc_kind": raw_kind,
            "lint": record_lint_kind(kind),
        }
        if item is not None:
            declared = item_declared_type(item, raw_kind)
            if declared is not None:
                record["declared_type"] = stable_value(declared)
                if kind == "value" and doc is not None:
                    self.record_value_type_ids(rendered, doc, item, raw_kind)
        self.records[(rendered, kind, raw_kind)] = record

    def track_seed_item(self, doc: Rustdoc, item_id: str, raw_kind: str) -> None:
        kind = normalize_kind(raw_kind)
        if kind in self.seed_item_ids:
            self.seed_item_ids[kind].add((doc.crate_name, item_id))

    def add_field(
        self,
        doc: Rustdoc,
        owner: tuple[str, ...],
        field_id: Any,
        *,
        fallback_name: str | None = None,
        inherited_visibility: bool = False,
    ) -> None:
        field = doc.item(field_id)
        if field is None or (not inherited_visibility and not is_public(field)):
            return
        name = field.get("name") or fallback_name
        if name is not None:
            self.add(owner + (str(name),), "struct_field", field)

    def item_kind(self, doc: Rustdoc, item_id: Any) -> str | None:
        item = doc.item(item_id)
        path_entry = doc.path_entry(item_id)
        fallback = path_entry.get("kind") if path_entry else None
        return rustdoc_kind(item, fallback) if item else fallback

    def resolve_target(self, source: Rustdoc, item_id: Any) -> tuple[Rustdoc | None, str | None, tuple[str, ...] | None, str | None]:
        if isinstance(item_id, dict):
            item_id = item_id.get("id")
        if item_id is None:
            return None, None, None, None
        item_id = str(item_id)
        direct = source.item(item_id)
        path_entry = source.path_entry(item_id)
        target_path = tuple(str(part) for part in path_entry.get("path", [])) if path_entry else None
        target_kind = self.item_kind(source, item_id)
        if direct is not None:
            return source, item_id, target_path, target_kind
        if target_path:
            target_doc = self.docs.get(target_path[0])
            if target_doc:
                target_id = target_doc.id_at_path(target_path)
                if target_id is not None:
                    target_kind = self.item_kind(target_doc, target_id) or target_kind
                    return target_doc, target_id, target_path, target_kind
        return None, None, target_path, target_kind

    def collect_seed(self, seed: str) -> None:
        path = tuple(seed.split("::"))
        crate_name = path[0]
        doc = self.docs.get(crate_name)
        if doc is None:
            raise InventoryError(f"no Rustdoc JSON for seed crate {crate_name}")
        seed_id = doc.id_at_path(path, "module")
        if seed_id is None:
            seed_id = self.find_local_item(doc, path)
        if seed_id is None:
            raise InventoryError(f"Rustdoc JSON does not expose seed module {seed}")
        seed_item = doc.item(seed_id)
        if seed_item is None or rustdoc_kind(seed_item, "module") != "module":
            raise InventoryError(f"seed path {seed} does not resolve to a module")
        self.walk_module(doc, seed_id, path)

        # Rustdoc's path index includes public associated items. It also catches
        # declarations whose parent item is emitted through a re-export.
        for item_id, entry in doc.paths.items():
            item_path = entry.get("path")
            if not isinstance(item_path, list):
                continue
            item_path = tuple(str(part) for part in item_path)
            if item_path[: len(path)] != path:
                continue
            raw_kind = entry.get("kind") or self.item_kind(doc, item_id)
            target_doc, target_id, _, target_kind = self.resolve_target(doc, item_id)
            if target_doc is not None and target_id is not None and target_kind is not None:
                self.walk_item(target_doc, target_id, target_kind, item_path)
            elif raw_kind and normalize_kind(raw_kind):
                self.add(item_path, raw_kind, doc.item(item_id), doc)
    def find_local_item(self, doc: Rustdoc, path: tuple[str, ...]) -> str | None:
        current_doc = doc
        current_id = doc.root_id
        for segment in path[1:]:
            module = current_doc.item(current_id)
            if module is None or rustdoc_kind(module) != "module":
                return None
            children = item_payload(module).get("items", [])
            match = None
            for child_id in children:
                child = current_doc.item(child_id)
                if child and child.get("name") == segment and is_public(child):
                    match = str(child_id)
                    break
            if match is None:
                return None
            current_id = match
        return current_id

    def walk_module(self, doc: Rustdoc, item_id: str, path: tuple[str, ...]) -> None:
        visit_key = (doc.crate_name, item_id, path)
        if visit_key in self.visited_modules:
            return
        self.visited_modules.add(visit_key)
        item = doc.item(item_id)
        if item is None:
            raise InventoryError(f"Rustdoc module {path} has no index item")
        self.add(path, "module", item, doc)
        module = item_payload(item)
        for child_id in module.get("items", []):
            child = doc.item(child_id)
            if child is None or not is_public(child):
                continue
            child_kind = rustdoc_kind(child, (doc.path_entry(child_id) or {}).get("kind"))
            if child_kind in {"import", "use"}:
                self.walk_import(doc, child_id, child, path)
                continue
            name = child.get("name")
            if not name:
                raise InventoryError(f"public Rustdoc item in {'::'.join(path)} has no name")
            child_path = path + (str(name),)
            self.walk_item(doc, str(child_id), child_kind or "unknown", child_path)

    def walk_import(self, doc: Rustdoc, item_id: str, item: dict[str, Any], owner: tuple[str, ...]) -> None:
        payload = item_payload(item)
        target_id = payload.get("id")
        is_glob = bool(payload.get("is_glob"))
        alias_name = item.get("name") or payload.get("name")
        target_doc, resolved_id, target_path, target_kind = self.resolve_target(doc, target_id)
        if target_kind is None:
            source_path = payload.get("source", "<unknown>")
            raise InventoryError(
                f"cannot resolve public re-export {owner}::{alias_name or source_path}"
            )
        if is_glob:
            self.add(owner + ("*",), "import", item, doc)
            if target_kind != "module" or target_doc is None or resolved_id is None:
                source_path = payload.get("source", "<unknown>")
                raise InventoryError(f"cannot expand public glob {source_path} in {'::'.join(owner)}")
            self.walk_module(target_doc, resolved_id, owner)
            return
        if not alias_name:
            raise InventoryError(f"public re-export at {'::'.join(owner)} has no local name")
        alias_path = owner + (str(alias_name),)
        if target_doc is not None and resolved_id is not None:
            self.walk_item(target_doc, resolved_id, target_kind, alias_path)
        else:
            self.add(alias_path, target_kind, item, doc)
        if target_kind == "module":
            if target_doc is None or resolved_id is None:
                raise InventoryError(f"cannot follow public module re-export {'::'.join(alias_path)}")
            self.walk_module(target_doc, resolved_id, alias_path)

    def walk_item(self, doc: Rustdoc, item_id: str, raw_kind: str, path: tuple[str, ...]) -> None:
        visit_key = (doc.crate_name, item_id, path)
        if visit_key in self.visited_items:
            return
        self.visited_items.add(visit_key)
        item = doc.item(item_id)
        self.track_seed_item(doc, item_id, raw_kind)
        self.add(path, raw_kind, item, doc)
        kind = normalize_kind(raw_kind)
        if kind == "module":
            self.walk_module(doc, item_id, path)
        elif kind == "type":
            self.walk_associated(doc, item_id, path)
        elif raw_kind == "extern_crate":
            target_doc, target_id, target_path, target_kind = self.resolve_target(doc, item_payload(item or {}).get("id"))
            if target_kind == "module" and target_doc and target_id:
                self.walk_module(target_doc, target_id, path)
    def walk_associated(self, doc: Rustdoc, item_id: str, path: tuple[str, ...]) -> None:
        item = doc.item(item_id)
        if item is None:
            return
        raw_kind = rustdoc_kind(item)
        payload = item_payload(item)
        if raw_kind in {"struct", "union"}:
            self._walk_struct_fields(doc, path, payload)
        elif raw_kind == "enum":
            self._walk_enum_variants(doc, path, payload)
        for associated_id, associated, associated_kind in self.public_associated_items(
            doc, item, path
        ):
            self.walk_item(
                doc,
                associated_id,
                associated_kind,
                path + (str(associated["name"]),),
            )

    def _walk_struct_fields(
        self, doc: Rustdoc, path: tuple[str, ...], payload: dict[str, Any]
    ) -> None:
        field_ids, tuple_fields = _struct_field_ids(payload)
        for index, field_id in enumerate(field_ids):
            self.add_field(
                doc,
                path,
                field_id,
                fallback_name=str(index) if tuple_fields else None,
            )

    def _walk_enum_variants(
        self, doc: Rustdoc, path: tuple[str, ...], payload: dict[str, Any]
    ) -> None:
        for variant_id in payload.get("variants", []):
            self._walk_enum_variant(doc, path, variant_id)

    def _walk_enum_variant(
        self, doc: Rustdoc, path: tuple[str, ...], variant_id: str
    ) -> None:
        variant = doc.item(variant_id)
        if variant is None:
            return
        name = variant.get("name")
        if not name:
            raise InventoryError(f"public enum variant in {'::'.join(path)} has no name")
        variant_path = path + (str(name),)
        self.add(variant_path, "variant", variant)
        field_ids, tuple_fields = _variant_field_ids(item_payload(variant))
        for index, field_id in enumerate(field_ids):
            self.add_field(
                doc,
                variant_path,
                field_id,
                fallback_name=str(index) if tuple_fields else None,
                inherited_visibility=True,
            )

    def public_associated_items(
        self, doc: Rustdoc, item: dict[str, Any], path: tuple[str, ...]
    ) -> Iterator[tuple[str, dict[str, Any], str]]:
        payload = item_payload(item)
        groups = []
        if rustdoc_kind(item) == "trait":
            groups.append((payload.get("items", []), True))
        for impl_id in payload.get("impls", []):
            impl = doc.item(impl_id)
            if impl is None:
                continue
            impl_payload = item_payload(impl)
            if impl_payload.get("trait") is None:
                groups.append((impl_payload.get("items", []), False))
        for associated_ids, trait_member in groups:
            for associated_id in associated_ids:
                associated = doc.item(associated_id)
                if associated is None or not is_public(
                    associated, trait_member=trait_member
                ):
                    continue
                if not associated.get("name"):
                    raise InventoryError(
                        f"public associated item in {'::'.join(path)} has no name"
                    )
                associated_kind = rustdoc_kind(
                    associated,
                    (doc.path_entry(associated_id) or {}).get("kind"),
                )
                yield str(associated_id), associated, associated_kind or "unknown"


    def record_external_alias(
        self,
        path: tuple[str, ...],
        raw_kind: str,
        target_doc: Rustdoc,
        target_id: str,
        target_path: tuple[str, ...] | None,
    ) -> None:
        kind = normalize_kind(raw_kind)
        if kind not in {*LINT_NAMES, "value"}:
            return
        if target_path is None:
            entry = target_doc.path_entry(target_id)
            raw_path = entry.get("path") if entry else None
            if isinstance(raw_path, list):
                target_path = tuple(str(part) for part in raw_path)
        if target_path is None:
            raise InventoryError(
                f"cannot identify Rustdoc target path for alias {'::'.join(path)}"
            )
        rendered = "::".join(path)
        target = "::".join(target_path)
        if rendered != target:
            self.external_aliases[(rendered, kind)] = {
                "path": rendered,
                "kind": kind,
                "target": target,
            }

    def add_external_alias_target(
        self,
        target_doc: Rustdoc | None,
        target_id: str | None,
        target_path: tuple[str, ...] | None,
        raw_kind: str | None,
        alias_path: tuple[str, ...],
    ) -> None:
        kind = normalize_kind(raw_kind)
        if kind not in self.seed_item_ids or target_doc is None or target_id is None:
            return
        if (target_doc.crate_name, target_id) not in self.seed_item_ids[kind]:
            return
        self.record_external_alias(alias_path, raw_kind or kind, target_doc, target_id, target_path)
        self.walk_item(target_doc, target_id, raw_kind or kind, alias_path)

    def path_is_seed(self, path: tuple[str, ...] | None) -> bool:
        if path is None:
            return False
        return any(path[: len(seed_path)] == seed_path for seed_path in self.seed_paths)

    def walk_public_alias_module(
        self,
        doc: Rustdoc,
        item_id: str,
        path: tuple[str, ...],
        ancestors: frozenset[tuple[str, str]],
    ) -> None:
        module_key = (doc.crate_name, item_id)
        visit_key = (doc.crate_name, item_id, path)
        if module_key in ancestors or visit_key in self.visited_alias_modules:
            return
        self.visited_alias_modules.add(visit_key)
        module = doc.item(item_id)
        if module is None or rustdoc_kind(module) != "module":
            return
        ancestors = ancestors | {module_key}
        for child_id in item_payload(module).get("items", []):
            child = doc.item(child_id)
            if child is None or not is_public(child):
                continue
            self._walk_alias_module_child(doc, str(child_id), child, path, ancestors)

    def _walk_alias_module_child(
        self,
        doc: Rustdoc,
        child_id: str,
        child: dict[str, Any],
        path: tuple[str, ...],
        ancestors: frozenset[tuple[str, str]],
    ) -> None:
        raw_kind = rustdoc_kind(child, (doc.path_entry(child_id) or {}).get("kind"))
        name = child.get("name")
        child_path = path + (str(name),) if name else path
        if raw_kind == "module":
            if not name:
                raise InventoryError(f"public Rustdoc module in {'::'.join(path)} has no name")
            self.walk_public_alias_module(doc, child_id, child_path, ancestors)
        elif raw_kind in {"import", "use", "extern_crate"}:
            self._walk_import_alias_child(doc, child, name, child_path, path, ancestors)
        else:
            self._walk_seed_alias_child(doc, child_id, child, name, raw_kind, path)

    def _walk_import_alias_child(
        self,
        doc: Rustdoc,
        child: dict[str, Any],
        name: str | None,
        child_path: tuple[str, ...],
        path: tuple[str, ...],
        ancestors: frozenset[tuple[str, str]],
    ) -> None:
        payload = item_payload(child)
        target_id = payload.get("id")
        target_doc, resolved_id, target_path, target_kind = self.resolve_target(doc, target_id)
        if target_kind is None:
            if self.path_is_seed(target_path):
                raise InventoryError(
                    f"cannot resolve potential seed re-export {'::'.join(child_path)}"
                )
            return
        is_glob = bool(payload.get("is_glob"))
        alias_name = name or payload.get("name")
        if target_kind == "module":
            self._walk_module_reexport(
                target_doc, resolved_id, target_path, is_glob, alias_name,
                path=path, child_path=child_path, ancestors=ancestors,
            )
            return
        if is_glob or not alias_name:
            return
        self.add_external_alias_target(
            target_doc, resolved_id, target_path, target_kind, path + (str(alias_name),)
        )

    def _walk_module_reexport(
        self,
        target_doc: Rustdoc | None,
        resolved_id: str | None,
        target_path: tuple[str, ...] | None,
        is_glob: bool,
        alias_name: str | None,
        *,
        path: tuple[str, ...],
        child_path: tuple[str, ...],
        ancestors: frozenset[tuple[str, str]],
    ) -> None:
        if target_doc is None or resolved_id is None:
            if self.path_is_seed(target_path):
                raise InventoryError(
                    f"cannot follow potential seed module re-export {'::'.join(child_path)}"
                )
            return
        alias_path = path if is_glob else path + (str(alias_name),) if alias_name else None
        if alias_path is not None:
            self.walk_public_alias_module(target_doc, resolved_id, alias_path, ancestors)
        elif self.path_is_seed(target_path):
            raise InventoryError(
                f"public module re-export in {'::'.join(path)} has no local name"
            )

    def _walk_seed_alias_child(
        self,
        doc: Rustdoc,
        child_id: str,
        child: dict[str, Any],
        name: str | None,
        raw_kind: str | None,
        path: tuple[str, ...],
    ) -> None:
        kind = normalize_kind(raw_kind)
        if not (
            name and kind in self.seed_item_ids and (doc.crate_name, child_id) in self.seed_item_ids[kind]
        ):
            return
        alias_path = path + (str(name),)
        target_path_entry = doc.path_entry(child_id)
        target_path_raw = target_path_entry.get("path") if target_path_entry else None
        canonical_path = (
            tuple(str(part) for part in target_path_raw)
            if isinstance(target_path_raw, list)
            else None
        )
        self.record_external_alias(alias_path, raw_kind or kind, doc, child_id, canonical_path)
        self.walk_item(doc, child_id, raw_kind or kind, alias_path)

    def collect_external_aliases(self) -> None:
        for doc in self.docs.values():
            root = doc.item(doc.root_id)
            if root is None:
                raise InventoryError(f"Rustdoc root is missing for {doc.crate_name}")
            root_name = root.get("name") or doc.crate_name
            self.walk_public_alias_module(
                doc,
                doc.root_id,
                (str(root_name),),
                frozenset(),
            )

    def collect_public_type_aliases(self) -> None:
        candidates = self._type_alias_candidates()
        recorded_paths: set[tuple[str, str]] = set()
        while True:
            discovered_type = False
            for path, doc, item_id, item in candidates:
                if self._resolve_type_alias(path, doc, item_id, item, recorded_paths):
                    discovered_type = True
            if not discovered_type:
                break

    def _type_alias_candidates(
        self,
    ) -> list[tuple[tuple[str, ...], Rustdoc, str, dict[str, Any]]]:
        candidates: list[tuple[tuple[str, ...], Rustdoc, str, dict[str, Any]]] = []
        for doc in self.docs.values():
            for item_id, entry in doc.paths.items():
                candidate = self._type_alias_candidate(doc, item_id, entry)
                if candidate is not None:
                    candidates.append(candidate)
        return candidates

    def _type_alias_candidate(
        self, doc: Rustdoc, item_id: str, entry: dict[str, Any]
    ) -> tuple[tuple[str, ...], Rustdoc, str, dict[str, Any]] | None:
        raw_path = entry.get("path")
        if not isinstance(raw_path, list):
            return None
        raw_kind = entry.get("kind") or self.item_kind(doc, item_id)
        if raw_kind != "type_alias":
            return None
        target_doc, target_id, _, target_kind = self.resolve_target(doc, item_id)
        if target_doc is None or target_id is None or target_kind != "type_alias":
            return None
        item = target_doc.item(target_id)
        if item is None or not is_public(item):
            return None
        return (tuple(str(part) for part in raw_path), target_doc, target_id, item)

    def _resolve_type_alias(
        self,
        path: tuple[str, ...],
        doc: Rustdoc,
        item_id: str,
        item: dict[str, Any],
        recorded_paths: set[tuple[str, str]],
    ) -> bool:
        declared = item_declared_type(item, "type_alias")
        if declared is None:
            return False
        targets = self.resolve_type_ids(doc, declared) & self.seed_item_ids["type"]
        if not targets:
            return False
        item_key = (doc.crate_name, item_id)
        discovered = False
        if item_key not in self.seed_item_ids["type"]:
            self.seed_item_ids["type"].add(item_key)
            discovered = True
        rendered = "::".join(path)
        record_key = (rendered, "type")
        if record_key in recorded_paths:
            return discovered
        self.add(path, "type_alias", item, doc)
        if not self.path_is_seed(path):
            _record_alias_targets(self, record_key, rendered, targets)
        recorded_paths.add(record_key)
        return discovered

    def collect_public_value_declarations(self) -> None:
        for doc in self.docs.values():
            for item_id, entry in doc.paths.items():
                record = self._value_declaration(doc, item_id, entry)
                if record is not None:
                    value_doc, item, value_kind, path = record
                    _record_value_declaration(self, value_doc, item, value_kind, path)

    def _value_declaration(
        self, doc: Rustdoc, item_id: str, entry: dict[str, Any]
    ) -> tuple[Rustdoc, dict[str, Any], str, tuple[str, ...]] | None:
        raw_path = entry.get("path")
        if not isinstance(raw_path, list):
            return None
        raw_kind = entry.get("kind") or self.item_kind(doc, item_id)
        if normalize_kind(raw_kind) not in {"type", "value"}:
            return None
        target_doc, target_id, _, target_kind = self.resolve_target(doc, item_id)
        if target_doc is not None and target_id is not None:
            item = target_doc.item(target_id)
            value_doc = target_doc
            value_kind = target_kind or raw_kind
        else:
            item = doc.item(item_id)
            value_doc = doc
            value_kind = raw_kind
        if item is None or value_kind is None or not is_public(item):
            return None
        return (value_doc, item, value_kind, tuple(str(part) for part in raw_path))

    def unlinted_value_items(self) -> list[dict[str, Any]]:
        denied_types = self.seed_item_ids["type"]
        return [
            {
                "path": path,
                "declared_type": self.value_declared_types[path],
            }
            for path, referenced_types in sorted(self.value_type_ids.items())
            if referenced_types & denied_types
        ]


def _struct_field_ids(payload: dict[str, Any]) -> tuple[list[Any], bool]:
    struct_kind = payload.get("kind", {})
    if isinstance(struct_kind, dict):
        variant, details = next(iter(struct_kind.items()), (None, {}))
        if variant == "plain" and isinstance(details, dict):
            return details.get("fields", []), False
        if variant == "tuple" and isinstance(details, list):
            return details, True
    elif isinstance(payload.get("fields"), list):
        return payload["fields"], False
    return [], False


def _variant_field_ids(variant_payload: dict[str, Any]) -> tuple[list[Any], bool]:
    variant_kind = variant_payload.get("kind", {})
    if isinstance(variant_kind, dict):
        field_form, field_data = next(iter(variant_kind.items()), (None, {}))
        if field_form == "struct" and isinstance(field_data, dict):
            return field_data.get("fields", []), False
        if field_form == "tuple" and isinstance(field_data, list):
            return field_data, True
    return [], False


def _record_alias_targets(
    collector: "SeedCollector",
    record_key: tuple[str, str],
    rendered: str,
    targets: set[tuple[str, str]],
) -> None:
    target_paths: list[str] = []
    for crate_name, target_id in sorted(targets):
        target_doc = collector.docs.get(crate_name)
        target_entry = target_doc.path_entry(target_id) if target_doc else None
        target_path = target_entry.get("path") if target_entry else None
        if not isinstance(target_path, list):
            raise InventoryError(
                f"cannot identify denied target for public alias {rendered}"
            )
        target_paths.append("::".join(str(part) for part in target_path))
    collector.external_aliases[record_key] = {
        "path": rendered,
        "kind": "type",
        "target": ", ".join(sorted(set(target_paths))),
    }


def _record_value_declaration(
    collector: "SeedCollector",
    value_doc: Rustdoc,
    item: dict[str, Any],
    value_kind: str,
    path: tuple[str, ...],
) -> None:
    if normalize_kind(value_kind) == "value":
        collector.record_value_type_ids("::".join(path), value_doc, item, value_kind)
        return
    for _, associated, associated_kind in collector.public_associated_items(
        value_doc, item, path
    ):
        if normalize_kind(associated_kind) == "value":
            collector.record_value_type_ids(
                "::".join(path + (str(associated["name"]),)),
                value_doc,
                associated,
                associated_kind,
            )
