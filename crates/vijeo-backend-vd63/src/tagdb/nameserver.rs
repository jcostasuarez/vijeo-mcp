//! Árbol `Services/NameServer` y sus mutaciones sobre `TagDb`.

use std::collections::HashMap;

use super::props::{get, Prop};
use super::{prop, put_u16, put_u32, u16_at, u32_at, utf16, utf16_bytes, TagDb};

/// Nodo de `NameServer`.
#[derive(Debug, Clone)]
pub struct NsNode {
    pub at: usize,
    pub group: u32,
    pub kind: u16,
    /// (id, nombre, posición de la entrada, bytes de la entrada).
    pub entries: Vec<(u32, String, usize, usize)>,
    /// Posición del `u16` con el número de hijos.
    pub kids_at: usize,
    /// Fin del nodo con todos sus hijos.
    pub end: usize,
    pub parent: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct NameServer {
    pub nodes: Vec<NsNode>,
    pub counter_at: usize,
    /// Índice O(1): `entry_id → (índice en nodes, índice en entries)`.
    id_to_node: HashMap<u32, (usize, usize)>,
    /// Índice O(1): `group → índice en nodes`.
    group_to_node: HashMap<u32, usize>,
}

pub(super) fn shift_off(off: usize, delta: isize) -> usize {
    (off as isize + delta) as usize
}

impl NameServer {
    pub fn parse(b: &[u8]) -> Option<Self> {
        fn node(b: &[u8], at: usize, parent: Option<usize>, depth: usize, out: &mut Vec<NsNode>) -> Option<usize> {
            if depth > 64 || u16_at(b, at)? != 1 {
                return None;
            }
            let (group, kind, n) = (u32_at(b, at + 2)?, u16_at(b, at + 6)?, u16_at(b, at + 8)?);
            let mut i = at + 10;
            let mut entries = Vec::with_capacity(n as usize);
            for _ in 0..n {
                let id = u32_at(b, i)?;
                let len = u32_at(b, i + 4)? as usize;
                let body = b.get(i + 8..i + 8 + len)?;
                if len < 2 || !len.is_multiple_of(2) || body[len - 2..] != [0, 0] {
                    return None;
                }
                entries.push((id, utf16(&body[..len - 2])?, i, 8 + len));
                i += 8 + len;
            }
            let kids = u16_at(b, i)?;
            let me = out.len();
            out.push(NsNode { at, group, kind, entries, kids_at: i, end: 0, parent });
            let mut end = i + 2;
            for _ in 0..kids {
                end = node(b, end, Some(me), depth + 1, out)?;
            }
            out[me].end = end;
            Some(end)
        }
        if u16_at(b, 0)? != 1 {
            return None;
        }
        let mut nodes = Vec::new();
        let mut end = 4;
        for _ in 0..u16_at(b, 2)? {
            end = node(b, end, None, 0, &mut nodes)?;
        }
        u32_at(b, end)?;
        let mut ns = NameServer { nodes, counter_at: end, id_to_node: HashMap::new(), group_to_node: HashMap::new() };
        ns.rebuild_maps();
        Some(ns)
    }

    fn rebuild_maps(&mut self) {
        self.id_to_node.clear();
        self.group_to_node.clear();
        for (ni, n) in self.nodes.iter().enumerate() {
            self.group_to_node.entry(n.group).or_insert(ni);
            for (ei, e) in n.entries.iter().enumerate() {
                self.id_to_node.entry(e.0).or_insert((ni, ei));
            }
        }
    }

    /// Desplaza los offsets en `NameServer` tras un splice en `pos` con cambio de longitud `delta`,
    /// actualizando ancestros de `owner_node` y todos los nodos posteriores a `pos`.
    fn shift_after(&mut self, owner_node: usize, pos: usize, delta: isize) {
        if delta == 0 {
            return;
        }
        let mut anc = self.nodes[owner_node].parent;
        while let Some(p) = anc {
            self.nodes[p].end = shift_off(self.nodes[p].end, delta);
            anc = self.nodes[p].parent;
        }
        for (ni, n) in self.nodes.iter_mut().enumerate() {
            if ni == owner_node {
                continue;
            }
            if n.at >= pos {
                n.at = shift_off(n.at, delta);
                n.kids_at = shift_off(n.kids_at, delta);
                n.end = shift_off(n.end, delta);
                for e in &mut n.entries {
                    e.2 = shift_off(e.2, delta);
                }
            }
        }
        self.counter_at = shift_off(self.counter_at, delta);
    }

    pub fn name(&self, id: u32) -> Option<&str> {
        let &(ni, ei) = self.id_to_node.get(&id)?;
        self.nodes.get(ni)?.entries.get(ei).map(|e| e.1.as_str())
    }

    /// Nodo cuyo grupo es `group` (los contenedores de las carpetas).
    pub fn node_of_group(&self, group: u32) -> Option<usize> {
        self.group_to_node.get(&group).copied()
    }

    /// Nodo que tiene la entrada `id`.
    pub fn node_with_entry(&self, id: u32) -> Option<usize> {
        self.id_to_node.get(&id).map(|&(ni, _)| ni)
    }
}

impl TagDb {
    /// Nodo de NameServer con los nombres de primer nivel (variables y carpetas de la raíz, también las del sistema).
    fn root_container(&self) -> Result<usize, String> {
        self.vars
            .iter()
            .filter(|v| get(&v.props, prop::PARENT).is_none())
            .filter_map(|v| get(&v.props, prop::NAME).and_then(Prop::int))
            .chain(self.folders.iter().filter(|f| f.parent == 0).map(|f| f.name_id))
            .find_map(|id| self.names.node_with_entry(id))
            .ok_or_else(|| "no se encontró el nodo de nombres de la raíz en NameServer".into())
    }

    /// Nodo de NameServer donde van los nombres de lo que contiene la carpeta (`0` = raíz).
    pub(super) fn container_of(&self, folder: u32) -> Result<usize, String> {
        if folder == 0 {
            return self.root_container();
        }
        let f = self.folders.iter().find(|f| f.id == folder).ok_or("carpeta inexistente")?;
        self.names.node_of_group(f.container).ok_or_else(|| format!("no está el nodo {} de la carpeta «{}» en NameServer", f.container, f.path))
    }

    /// ¿Hay ya algo llamado `short` (variable o carpeta) en la carpeta?
    pub(super) fn taken(&self, node: usize, short: &str) -> bool {
        self.names.nodes[node].entries.iter().any(|e| e.1.eq_ignore_ascii_case(short))
    }

    pub(super) fn new_name_id(&mut self) -> u32 {
        let at = self.names.counter_at;
        let id = u32_at(&self.ns, at).unwrap_or_default() + 1;
        put_u32(&mut self.ns, at, id);
        id
    }

    pub(super) fn ns_add_entry(&mut self, node: usize, id: u32, name: &str) -> Result<(), String> {
        let (at, kids_at) = (self.names.nodes[node].at, self.names.nodes[node].kids_at);
        let mut text = utf16_bytes(name);
        text.extend([0, 0]);
        let mut entry = id.to_le_bytes().to_vec();
        entry.extend((text.len() as u32).to_le_bytes());
        entry.extend(text);
        let delta = entry.len() as isize;
        let entry_len = entry.len();
        self.ns.splice(kids_at..kids_at, entry);
        let n = u16_at(&self.ns, at + 8).unwrap_or_default() + 1;
        put_u16(&mut self.ns, at + 8, n);
        let ei = self.names.nodes[node].entries.len();
        self.names.nodes[node].entries.push((id, name.to_owned(), kids_at, entry_len));
        self.names.nodes[node].kids_at = shift_off(self.names.nodes[node].kids_at, delta);
        self.names.nodes[node].end = shift_off(self.names.nodes[node].end, delta);
        self.names.id_to_node.insert(id, (node, ei));
        self.names.shift_after(node, kids_at, delta);
        Ok(())
    }

    pub(super) fn ns_remove_entry(&mut self, id: u32) -> Result<(), String> {
        let (node, ei) = self.names.id_to_node.remove(&id).ok_or_else(|| format!("el nombre {id} no está en NameServer"))?;
        let at = self.names.nodes[node].at;
        let (_, _, pos, size) = self.names.nodes[node].entries.remove(ei);
        let delta = -(size as isize);
        self.ns.drain(pos..pos + size);
        let n = u16_at(&self.ns, at + 8).unwrap_or_default() - 1;
        put_u16(&mut self.ns, at + 8, n);
        for (i, e) in self.names.nodes[node].entries.iter_mut().enumerate().skip(ei) {
            e.2 = shift_off(e.2, delta);
            self.names.id_to_node.insert(e.0, (node, i));
        }
        self.names.nodes[node].kids_at = shift_off(self.names.nodes[node].kids_at, delta);
        self.names.nodes[node].end = shift_off(self.names.nodes[node].end, delta);
        self.names.shift_after(node, pos, delta);
        Ok(())
    }

    /// Nodo contenedor nuevo y vacío para una carpeta: hijo del mismo nodo que los de las demás carpetas (el del target),
    /// al final.
    pub(super) fn ns_add_container(&mut self, group: u32) -> Result<(), String> {
        let parent = self
            .folders
            .iter()
            .find_map(|f| self.names.node_of_group(f.container))
            .and_then(|i| self.names.nodes[i].parent)
            .unwrap_or(0);
        let (end, kids_at) = (self.names.nodes[parent].end, self.names.nodes[parent].kids_at);
        let mut node = 1u16.to_le_bytes().to_vec();
        node.extend(group.to_le_bytes());
        node.extend([0u8; 6]); // tipo 0, 0 nombres, 0 hijos
        let delta = node.len() as isize;
        self.ns.splice(end..end, node);
        let kids = u16_at(&self.ns, kids_at).unwrap_or_default() + 1;
        put_u16(&mut self.ns, kids_at, kids);
        self.names.nodes[parent].end = shift_off(self.names.nodes[parent].end, delta);
        self.names.shift_after(parent, end, delta);
        let new_idx = self.names.nodes.len();
        self.names.nodes.push(NsNode {
            at: end,
            group,
            kind: 0,
            entries: Vec::new(),
            kids_at: end + 10,
            end: end + 12,
            parent: Some(parent),
        });
        self.names.group_to_node.insert(group, new_idx);
        Ok(())
    }

    pub(super) fn ns_remove_container(&mut self, group: u32) -> Result<(), String> {
        let i = self.names.node_of_group(group).ok_or_else(|| format!("no está el nodo {group} en NameServer"))?;
        let n = &self.names.nodes[i];
        if !n.entries.is_empty() || n.end != n.kids_at + 2 {
            return Err(format!("el nodo {group} de NameServer no está vacío"));
        }
        let (at, end, parent) = (n.at, n.end, n.parent);
        self.ns.drain(at..end);
        if let Some(p) = parent {
            let kids_at = self.names.nodes[p].kids_at;
            let kids = u16_at(&self.ns, kids_at).unwrap_or_default() - 1;
            put_u16(&mut self.ns, kids_at, kids);
        }
        self.names = NameServer::parse(&self.ns).ok_or("NameServer quedó ilegible")?;
        Ok(())
    }

    /// Cambia el texto de la entrada `id` de `NameServer` (en su sitio, con el mismo id), actualizando offsets en memoria.
    pub(super) fn ns_set_entry(&mut self, id: u32, name: &str) -> Result<(), String> {
        let &(node, ei) = self.names.id_to_node.get(&id).ok_or_else(|| format!("el nombre {id} no está en NameServer"))?;
        let (_, _, pos, size) = self.names.nodes[node].entries[ei];
        let mut text = utf16_bytes(name);
        text.extend([0, 0]);
        let mut entry = id.to_le_bytes().to_vec();
        entry.extend((text.len() as u32).to_le_bytes());
        entry.extend(text);
        let new_size = entry.len();
        let delta = new_size as isize - size as isize;
        self.ns.splice(pos..pos + size, entry);
        let e = &mut self.names.nodes[node].entries[ei];
        e.1 = name.to_owned();
        e.3 = new_size;
        if delta != 0 {
            for e in self.names.nodes[node].entries.iter_mut().skip(ei + 1) {
                e.2 = shift_off(e.2, delta);
            }
            self.names.nodes[node].kids_at = shift_off(self.names.nodes[node].kids_at, delta);
            self.names.nodes[node].end = shift_off(self.names.nodes[node].end, delta);
            self.names.shift_after(node, pos, delta);
        }
        Ok(())
    }
}
