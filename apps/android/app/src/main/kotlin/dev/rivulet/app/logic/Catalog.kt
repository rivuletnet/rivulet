package dev.rivulet.app.logic

import dev.rivulet.control.array
import dev.rivulet.control.boolean
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * Node, group and endpoint types as the kernel's configuration schema describes them:
 * display names, roles, the server field, secrets, which fields come first. The app has
 * no code of its own per protocol; a type the kernel adds shows up here. The same
 * reading as the panel (`catalog.ts`) and the macOS App.
 */
class Catalog private constructor(private val root: JsonElement) {
    /** How interfaces treat a type (`x-rivulet-role`). */
    enum class Role(val raw: String) {
        Node("node"), Group("group"), Direct("direct"), Block("block"), Endpoint("endpoint");

        companion object {
            fun of(raw: String?): Role? = entries.firstOrNull { it.raw == raw }
        }
    }

    data class Field(
        val name: String,
        /** The label (`title`), else the field's name. */
        private val schemaTitle: String?,
        private val schemaDescription: String,
        val required: Boolean,
        /** A password or key, masked (`x-rivulet-secret`). */
        val secret: Boolean,
        /** Names a node, group or endpoint (`x-rivulet-reference`). */
        val reference: Boolean,
        /** The field's schema, `$ref`s resolved, for nested settings. */
        val schema: JsonElement,
    ) {
        val title: String get() = schemaTitle?.let(SchemaText::annotation) ?: name
        val description: String get() = SchemaText.annotation(schemaDescription)
    }

    /** The schema definition a type comes from; each is a section of the profile. */
    enum class Kind(val raw: String) {
        Node("node"), Group("group"), Endpoint("endpoint");

        /** The profile section holding components of this kind. */
        val section: String get() = raw + "s"
    }

    data class TypeSpec(
        val kind: Kind,
        val type: String,
        private val schemaTitle: String?,
        private val schemaDescription: String,
        val role: Role,
        /** The display name over TLS (`x-rivulet-tls-title`), like `HTTPS`. */
        val tlsTitle: String?,
        /** The field holding a node's `host:port` address. */
        val server: String?,
        /** Fields shown first, in order (`x-rivulet-primary`, required ones included). */
        val primary: List<Field>,
        /** Every other field but `type` and `name`. */
        val more: List<Field>,
        /** Position in the schema, for listing types in its order. */
        val order: Int,
    ) {
        val title: String get() = schemaTitle?.let(SchemaText::annotation) ?: type
        val description: String get() = SchemaText.annotation(schemaDescription)
    }

    val types: Map<String, TypeSpec>

    val isEmpty: Boolean get() = types.isEmpty()

    init {
        val found = LinkedHashMap<String, TypeSpec>()
        var order = 0
        for (kind in Kind.entries) {
            for (branch in root["\$defs"][kind.raw]["oneOf"].array ?: emptyList()) {
                val spec = typeSpec(kind, resolve(branch), order) ?: continue
                // Sections share names, not types; the first definition wins.
                if (found.containsKey(spec.type)) continue
                order += 1
                found[spec.type] = spec
            }
        }
        types = found
    }

    /** Follows `$ref` to the definition it names, keeping sibling keywords. */
    fun resolve(s: JsonElement): JsonElement {
        var cur = s
        repeat(16) {
            val o = cur as? JsonObject ?: return cur
            val ref = o["\$ref"].string ?: return cur
            if (!ref.startsWith("#/")) return cur
            var target: JsonElement? = root
            for (seg in ref.drop(2).split('/')) target = target[seg]
            val own = o - "\$ref"
            cur = when {
                own.isEmpty() -> target ?: JsonPrimitive(true)
                target is JsonObject -> JsonObject(target + own)
                else -> JsonObject(own)
            }
        }
        return cur
    }

    private fun typeSpec(kind: Kind, b: JsonElement, order: Int): TypeSpec? {
        val type = resolve(b["properties"]["type"] ?: JsonNull)["const"].string ?: return null
        val fields = fields(b)
        val byName = fields.associateBy { it.name }
        val primary = (b["x-rivulet-primary"].array ?: emptyList()).mapNotNull { it.string?.let(byName::get) }.toMutableList()
        // Required fields belong up front even if the schema forgot to say so.
        for (f in fields) {
            if (f.required && f.name != "type" && f.name != "name" && primary.none { it.name == f.name }) primary += f
        }
        val more = fields.filter { f -> f.name != "type" && f.name != "name" && primary.none { it.name == f.name } }
        val props = b["properties"]
        fun field(key: String): String? = b[key].string?.takeIf { props[it] != null }
        val fallback = when (kind) {
            Kind.Node -> Role.Node
            Kind.Group -> Role.Group
            Kind.Endpoint -> Role.Endpoint
        }
        val role = Role.of(b["x-rivulet-role"].string) ?: fallback
        val title = b["title"].string.orEmpty()
        return TypeSpec(
            kind = kind, type = type, schemaTitle = title.ifEmpty { null }, schemaDescription = b["description"].string.orEmpty(),
            role = role, tlsTitle = b["x-rivulet-tls-title"].string, server = field("x-rivulet-server"), primary = primary, more = more,
            order = order,
        )
    }

    /** The fields of an object schema, by name (the schema lists them in that order). */
    /** Whether a field's schema allows one value only: `const`, or an `enum` of one. */
    fun single(schema: JsonElement): Boolean =
        (schema as? JsonObject)?.containsKey("const") == true || schema["enum"].array?.size == 1

    fun fields(s: JsonElement): List<Field> {
        val r = resolve(s)
        val props = r["properties"] as? JsonObject ?: return emptyList()
        val required = (r["required"].array ?: emptyList()).mapNotNull { it.string }.toSet()
        // A field with one valid value (like `tls.enabled` of a protocol that always uses
        // TLS) has nothing to choose; no form shows it.
        return props.keys.sorted().filter { it == "type" || !single(resolve(props.getValue(it))) }.map { name ->
            val own = props.getValue(name)
            val rp = resolve(own)
            fun text(key: String) = own[key].string ?: rp[key].string
            Field(
                name = name, schemaTitle = text("title"), schemaDescription = text("description").orEmpty(),
                required = name in required,
                secret = own["x-rivulet-secret"].boolean == true || rp["x-rivulet-secret"].boolean == true,
                reference = own["x-rivulet-reference"].string == "outbound" || rp["x-rivulet-reference"].string == "outbound",
                schema = rp,
            )
        }
    }

    fun spec(type: String): TypeSpec? = types[type]

    /** What a type is for interfaces; a type the schema does not know is treated as a node, but for
     * those of the built-in ones. */
    fun role(type: String): Role = types[type]?.role ?: Profile.builtins.firstOrNull { it.first == type }?.second ?: Role.Node

    /** The type's display name, or the type itself when the schema has none. */
    fun label(type: String): String = types[type]?.title ?: type

    /** A component's display name: its type's, or the one over TLS when it has TLS on. */
    fun labelOf(o: JsonElement): String {
        val type = o["type"].string.orEmpty()
        val tls = types[type]?.tlsTitle
        return if (tls != null && o["tls"]["enabled"].boolean == true) tls else label(type)
    }

    /** Types with this role, in the schema's order. */
    fun ofRole(role: Role): List<TypeSpec> = types.values.filter { it.role == role }.sortedBy { it.order }

    /** The host of a node (an IPv6 address without brackets), or null. */
    fun host(o: JsonElement): String? = address(o)?.let { HostPort.split(it).first }?.takeIf { it.isNotEmpty() }

    /** A node's `server` as written: `host:port`, `[IPv6]:port`, or the host alone when the
     * protocol has a standard port; null without one. */
    fun address(o: JsonElement): String? {
        val spec = types[o["type"].string.orEmpty()] ?: return null
        val server = spec.server ?: return null
        return o[server].string?.takeIf { it.isNotEmpty() }
    }

    /** The fields of an endpoint's identity on this device (`device.endpoints.<name>`). */
    fun deviceEndpointFields(): Map<String, Field> =
        fields(root["\$defs"]["device"]["properties"]["endpoints"]["additionalProperties"] ?: JsonNull).associateBy { it.name }

    override fun equals(other: Any?) = other is Catalog && other.root == root

    override fun hashCode() = root.hashCode()

    companion object {
        /** A catalog that knows no types, until the schema arrives. */
        val empty = Catalog(JsonNull)

        fun of(schema: JsonElement) = Catalog(schema)
    }
}

/** What the screens keep of the configuration: names, types and roles, in order. */
data class ConfigSummary(
    val groups: List<String> = emptyList(),
    val types: Map<String, String> = emptyMap(),
    val roles: Map<String, Catalog.Role> = emptyMap(),
    /** Nodes, groups, then endpoints, in configuration order; then the built-in ones not
     * declared. */
    val components: List<Component> = emptyList(),
    /** Modes named by rules. */
    val ruleModes: Set<String> = emptySet(),
    /** Node sources, in configuration order; each is a group of its own too. */
    val subscriptions: List<String> = emptyList(),
    /** Whether a routing or DNS rule matches on the Wi-Fi name. */
    val matchesWifiName: Boolean = false,
    /** Where what no rule matches goes, and where a mode's own rule sends everything. */
    private val final: String? = null,
    private val modeExits: Map<String, String> = emptyMap(),
) {
    /** Where most of the traffic goes in [mode]. */
    fun exit(mode: String?): String? = modeExits[mode] ?: final

    /** Only what tells the way the traffic goes, without the nodes as they are configured. */
    val way: ConfigSummary get() = copy(types = emptyMap(), roles = roles.filterValues { it == Catalog.Role.Direct }, components = emptyList())

    /** A node, group or endpoint as configured, or a built-in one ([builtin]). */
    data class Component(val name: String, val type: String, val kind: Catalog.Kind, val value: JsonElement, val builtin: Boolean = false)

    /** The modes to offer: always `rule` (the kernel's default, which rules rarely name), then
     * `global` and `direct` when known, then the rest by name; the current mode is always
     * included. */
    fun modes(current: String?): List<String> {
        val found = ruleModes.toMutableSet()
        found += "rule"
        if (current != null) found += current
        val preferred = listOf("rule", "global", "direct")
        return preferred.filter { it in found } + (found - preferred.toSet()).sorted()
    }

    /** The name of the first direct node. */
    val directOutbound: String? get() = components.firstOrNull { roles[it.name] == Catalog.Role.Direct }?.name

    companion object {
        fun of(config: JsonElement, catalog: Catalog): ConfigSummary {
            val groups = mutableListOf<String>()
            val types = LinkedHashMap<String, String>()
            val roles = LinkedHashMap<String, Catalog.Role>()
            val components = mutableListOf<Component>()
            for (kind in Catalog.Kind.entries) {
                for (o in config[kind.section].array ?: emptyList()) {
                    val name = o["name"].string ?: continue
                    // A group may leave out its type: it is then a manual selector.
                    val type = o["type"].string ?: (if (kind == Catalog.Kind.Group) "selector" else null) ?: continue
                    types[name] = type
                    val role = when (kind) {
                        Catalog.Kind.Group -> Catalog.Role.Group
                        Catalog.Kind.Endpoint -> Catalog.Role.Endpoint
                        Catalog.Kind.Node -> catalog.role(type)
                    }
                    roles[name] = role
                    if (role == Catalog.Role.Group) groups += name
                    components += Component(name, type, kind, o)
                }
            }
            for ((name, role) in Profile.builtins) {
                if (name in types) continue
                types[name] = name
                roles[name] = role
                components += Component(name, name, Catalog.Kind.Node, JsonObject(mapOf("name" to JsonPrimitive(name), "type" to JsonPrimitive(name))), builtin = true)
            }
            val modes = mutableSetOf<String>()
            fun visit(c: JsonElement?) {
                if (c == null) return
                val m = c["mode"]
                m.string?.let { modes += it }
                m.array?.forEach { e -> e.string?.let { modes += it } }
                for (k in listOf("any", "all")) c[k].array?.forEach(::visit)
                visit(c["not"])
            }
            Profile.rules(config).forEach(::visit)
            val modeExits = LinkedHashMap<String, String>()
            for (rule in Profile.rules(config)) {
                val names = listOfNotNull(rule["mode"].string) + rule["mode"].array.orEmpty().mapNotNull { it.string }
                val to = rule["to"].string ?: continue
                // One with another condition takes only a part.
                if ((rule as JsonObject).keys.all { it in setOf("name", "mode", "to") }) names.forEach { modeExits.putIfAbsent(it, to) }
            }
            val sources = config["subscriptions"].array.orEmpty().mapNotNull(Profile::name)
            return ConfigSummary(groups, types, roles, components, modes, sources, matchesWifiName = listOf(config["rules"], config["dns"]["rules"]).any { RuleNetwork.uses(it, "wifi_ssid") }, config["final"].string, modeExits)
        }
    }
}
