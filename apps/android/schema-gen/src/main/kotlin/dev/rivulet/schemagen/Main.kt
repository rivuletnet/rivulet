// Generates control/src/main/kotlin/dev/rivulet/control/Schema.gen.kt from the control
// protocol schema (crates/control/schema/control.json).
//
//   ./gradlew generateSchema   write the file
//   ./gradlew checkSchema      fail when the file is out of date
//
// The generator understands exactly the JSON Schema constructs the daemon emits and stops
// with an error on anything else, so a schema change that needs a new mapping is noticed
// instead of silently becoming `JsonElement`. It reads the schema the same way as the
// macOS App's `rivulet-schema-gen`.
package dev.rivulet.schemagen

import java.io.File
import kotlin.system.exitProcess
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.doubleOrNull
import kotlinx.serialization.json.longOrNull

class GenError(message: String) : Exception(message)

const val PACKAGE = "dev.rivulet.control"

// MARK: - Names

val keywords = setOf(
    "as", "break", "class", "continue", "do", "else", "false", "for", "fun", "if", "in", "interface", "is",
    "null", "object", "package", "return", "super", "this", "throw", "true", "try", "typealias", "typeof",
    "val", "var", "when", "while",
)

fun parts(raw: String): List<String> = raw.split('_', '.', '-').filter { it.isNotEmpty() }

/** `quarter_hour` → `quarterHour`, `daemon.info` → `daemonInfo`. */
fun camel(raw: String): String {
    val p = parts(raw)
    if (p.isEmpty()) return raw
    return p.first() + p.drop(1).joinToString("") { upperFirst(it) }
}

/** `quarter_hour` → `QuarterHour`. */
fun pascal(raw: String): String {
    val name = parts(raw).joinToString("") { upperFirst(it) }
    return if (name.firstOrNull()?.isDigit() == true) "V$name" else name
}

fun upperFirst(s: String) = s.replaceFirstChar { it.uppercaseChar() }

fun ident(raw: String): String {
    val name = camel(raw)
    return if (name in keywords) "`$name`" else name
}

fun literal(s: String): String {
    val out = StringBuilder("\"")
    for (ch in s) {
        when (ch) {
            '"' -> out.append("\\\"")
            '\\' -> out.append("\\\\")
            '\n' -> out.append("\\n")
            '$' -> out.append("\\$")
            else -> out.append(ch)
        }
    }
    return out.append('"').toString()
}

fun doc(text: JsonElement?, indent: String): String {
    val s = (text as? JsonPrimitive)?.contentOrNull?.trim() ?: return ""
    if (s.isEmpty()) return ""
    val lines = s.replace("*/", "*&#47;").split("\n")
    if (lines.size == 1) return "$indent/** ${lines[0]} */\n"
    return "$indent/**\n" + lines.joinToString("") { if (it.isEmpty()) "$indent *\n" else "$indent * $it\n" } + "$indent */\n"
}

// MARK: - Schema helpers

val JsonElement.obj: JsonObject? get() = this as? JsonObject
fun JsonElement?.str(): String? = (this as? JsonPrimitive)?.takeIf { it.isString }?.content

fun isNull(s: JsonElement) = s.obj?.get("type").str() == "null"

/** Whether the schema accepts any JSON value (`true`, or `{}` with only annotations). */
fun isAny(s: JsonElement): Boolean {
    if (s is JsonPrimitive && s.booleanOrNull != null) return s.booleanOrNull!!
    val o = s.obj ?: return false
    return o.keys.all { it == "description" || it == "default" }
}

class Case(val value: String, val doc: JsonElement?)

/** String constants of an enum-like schema: `enum: [...]` or `oneOf` of `const`s. */
fun stringCases(s: JsonObject): List<Case>? {
    (s["enum"] as? JsonArray)?.let { values ->
        val strings = values.mapNotNull { it.str() }
        return if (strings.size == values.size) strings.map { Case(it, null) } else null
    }
    val variants = (s["oneOf"] as? JsonArray)?.map { it.obj ?: return null } ?: return null
    if (variants.isEmpty()) return null
    return variants.map { v -> Case(v["const"].str() ?: return null, v["description"]) }
}

/** A Kotlin type: its text, and whether a JSON `null` is allowed. */
data class KType(val text: String, val nullable: Boolean)

class Field(
    val json: String,
    val type: String,
    val optional: Boolean,
    /** A Kotlin expression, for non-optional fields with a default. */
    val defaultValue: String?,
    val doc: JsonElement?,
    val required: Boolean,
) {
    val decl get() = type + if (optional) "?" else ""
}

class Variant(val key: String, val type: String, val doc: JsonElement?)

class Generator(schema: JsonObject, private val schemaHash: String) {
    val defs: Map<String, JsonObject> =
        schema["\$defs"]?.obj?.mapValues { it.value.obj ?: throw GenError("${it.key} is not an object") }
            ?: throw GenError("schema has no \$defs")
    val methods: List<JsonObject> =
        (schema["x-methods"] as? JsonArray)?.map { it.obj ?: throw GenError("x-methods entry is not an object") }
            ?: throw GenError("schema has no x-methods")
    val out = StringBuilder()

    fun refName(ref: String) = ref.substringAfterLast('/')

    /** The Kotlin type of a property or item schema. `qualify` spells definitions out in
     * full, for code nested inside a type whose own members could shadow them. */
    fun type(s: JsonElement, path: String, qualify: Boolean = false): KType {
        if (isAny(s)) return KType("JsonElement", false)
        val o = s.obj ?: throw GenError("$path: unsupported schema $s")
        o["\$ref"].str()?.let { return KType(if (qualify) "$PACKAGE.${refName(it)}" else refName(it), false) }
        (o["anyOf"] as? JsonArray)?.let { any ->
            val nonNull = any.filter { !isNull(it) }
            if (nonNull.size != 1 || any.size != 2) throw GenError("$path: unsupported anyOf")
            return KType(type(nonNull[0], path, qualify).text, true)
        }
        (o["type"] as? JsonArray)?.let { types ->
            val names = types.map { it.str() ?: throw GenError("$path: type list") }
            val nonNull = names.filter { it != "null" }
            if (nonNull.size != 1 || names.size != 2) throw GenError("$path: unsupported type list")
            val single = JsonObject(o + ("type" to JsonPrimitive(nonNull[0])))
            return KType(type(single, path, qualify).text, true)
        }
        return when (o["type"].str()) {
            "string" -> {
                if (o["enum"] != null || o["const"] != null) throw GenError("$path: inline enum")
                KType("String", false)
            }
            "boolean" -> KType("Boolean", false)
            "number" -> KType("Double", false)
            // Unsigned 64-bit values (byte counts, identifiers) stay below 2^63 in practice;
            // `Long` keeps arithmetic in the app simple.
            "integer" -> when (val f = o["format"].str()) {
                "uint64", "int64", "uint", "uint32" -> KType("Long", false)
                "int32", "uint16", "int16", "uint8", "int", null -> KType("Int", false)
                else -> throw GenError("$path: unknown integer format $f")
            }
            "array" -> {
                val item = type(o["items"] ?: JsonPrimitive(true), "$path[]", qualify)
                val list = if (qualify) "kotlin.collections.List" else "List"
                KType("$list<${item.text}${if (item.nullable) "?" else ""}>", false)
            }
            "object" -> {
                if (o["properties"]?.obj?.isNotEmpty() == true) throw GenError("$path: inline object with properties")
                val extra = o["additionalProperties"]
                if (extra != null && !(extra is JsonPrimitive && extra.booleanOrNull != null)) {
                    val v = type(extra, "$path{}", qualify)
                    KType("Map<String, ${v.text}${if (v.nullable) "?" else ""}>", false)
                } else {
                    KType("JsonElement", false)
                }
            }
            else -> throw GenError("$path: unsupported schema $o")
        }
    }

    val integerTypes = setOf("Long", "Int")

    /** A Kotlin expression for a property's default, when it can be non-optional. */
    fun defaultExpression(value: JsonElement, t: String): String? {
        val bare = t.removePrefix("$PACKAGE.")
        if (bare.startsWith("Map<") && value.obj?.isEmpty() == true) return "emptyMap()"
        if (bare.startsWith("List<") && (value as? JsonArray)?.isEmpty() == true) return "emptyList()"
        val p = value as? JsonPrimitive ?: return null
        if (bare == "Boolean" && !p.isString) p.booleanOrNull?.let { return it.toString() }
        if (bare == "String" && p.isString) return literal(p.content)
        if (bare in integerTypes && !p.isString && p.booleanOrNull == null) {
            val n = p.longOrNull ?: return null
            return if (bare == "Long") "${n}L" else n.toString()
        }
        if (bare == "Double" && !p.isString) p.doubleOrNull?.let { return it.toString() }
        val def = defs[bare]
        if (def != null && p.isString) {
            val cases = stringCases(def)
            if (cases != null && cases.any { it.value == p.content }) return "$t.${pascal(p.content)}"
        }
        return null
    }

    fun fields(s: JsonObject, path: String, qualify: Boolean = false): List<Field> {
        val props = s["properties"]?.obj ?: JsonObject(emptyMap())
        val required = (s["required"] as? JsonArray)?.mapNotNull { it.str() }?.toSet() ?: emptySet()
        return props.keys.sorted().map { name ->
            val p = props.getValue(name)
            val t = type(p, "$path.$name", qualify)
            var nullable = t.nullable
            var def: String? = null
            if (name !in required && !nullable) {
                val d = p.obj?.get("default")
                if (d != null && d !is JsonNull) def = defaultExpression(d, t.text)
                if (def == null) nullable = true
            }
            if (t.text == "JsonElement" && name !in required) {
                nullable = true
                def = null
            }
            Field(name, t.text, nullable, def, p.obj?.get("description"), name in required)
        }
    }

    // MARK: Emitters

    fun serialName(json: String) = if (camel(json) == json) "" else "@SerialName(${literal(json)}) "

    /** The parameters of a data class or its surrogate, one per line. */
    fun params(fields: List<Field>, indent: String, docs: Boolean = true): String = fields.joinToString("") { f ->
        val default = f.defaultValue?.let { " = $it" } ?: if (f.optional) " = null" else ""
        (if (docs) doc(f.doc, indent) else "") + "$indent${serialName(f.json)}val ${ident(f.json)}: ${f.decl}$default,\n"
    }

    fun emitStringEnum(name: String, description: JsonElement?, cases: List<Case>) {
        if (cases.any { pascal(it.value) in setOf("Unknown", "Serializer", "Companion") }) {
            throw GenError("$name: a case collides with a generated member")
        }
        out.append(doc(description, ""))
        out.append("@Serializable(with = $name.Serializer::class)\n")
        out.append("sealed interface $name {\n")
        out.append("    /** The value as sent. */\n    val raw: String\n\n")
        for (c in cases) {
            out.append(doc(c.doc, "    "))
            out.append("    data object ${pascal(c.value)} : $name {\n        override val raw: String get() = ${literal(c.value)}\n    }\n\n")
        }
        out.append("    /** A value this version of the app does not know. */\n")
        out.append("    data class Unknown(override val raw: String) : $name\n\n")
        out.append("    companion object {\n")
        out.append("        val knownCases: List<$name> = listOf(${cases.joinToString(", ") { pascal(it.value) }})\n\n")
        out.append("        fun of(raw: String): $name = when (raw) {\n")
        for (c in cases) out.append("            ${literal(c.value)} -> ${pascal(c.value)}\n")
        out.append("            else -> Unknown(raw)\n        }\n    }\n\n")
        out.append("    object Serializer : StringEnumSerializer<$name>(${literal("$PACKAGE.$name")}, ::of, { it.raw })\n")
        out.append("}\n\n")
    }

    fun emitStruct(name: String, description: JsonElement?, fields: List<Field>) {
        out.append(doc(description, ""))
        out.append("@Serializable\n")
        if (fields.isEmpty()) {
            out.append("class $name {\n")
            out.append("    override fun equals(other: Any?): Boolean = other is $name\n\n")
            out.append("    override fun hashCode(): Int = 0\n\n")
            out.append("    override fun toString(): String = ${literal(name)}\n")
            out.append("}\n\n")
            return
        }
        out.append("data class $name(\n")
        out.append(params(fields, "    "))
        out.append(")\n\n")
    }

    /** `oneOf` of objects that differ in which single key they carry, such as
     * `{"event": …}` or `{"lost": …}`. */
    fun keyedVariants(def: JsonObject, path: String): List<Variant>? {
        val variants = (def["oneOf"] as? JsonArray)?.map { it.obj ?: return null } ?: return null
        val out = variants.map { v ->
            val props = v["properties"]?.obj ?: return null
            val req = (v["required"] as? JsonArray)?.mapNotNull { it.str() } ?: return null
            if (props.size != 1 || req.size != 1 || props[req[0]] == null) return null
            // A lone constant is a tag (`{"kind": "x"}`), not a key carrying a value.
            if (props.getValue(req[0]).obj?.get("const").str() != null) return null
            val t = type(props.getValue(req[0]), "$path.${req[0]}", qualify = true)
            Variant(req[0], t.text + if (t.nullable) "?" else "", v["description"] ?: props.getValue(req[0]).obj?.get("description"))
        }
        if (out.map { it.key }.toSet().size != out.size) return null
        return out
    }

    fun checkVariantNames(name: String, keys: List<String>, reserved: Set<String>) {
        val names = keys.map { pascal(it) }
        if (names.toSet().size != names.size || names.any { it in reserved }) {
            throw GenError("$name: variant names collide")
        }
    }

    fun variantClasses(parent: String, variants: List<Variant>, indent: String): String = variants.joinToString("") { v ->
        doc(v.doc, indent) + "${indent}data class ${pascal(v.key)}(val value: ${v.type}) : $parent\n"
    }

    fun keyedDecode(name: String, variants: List<Variant>, prefix: String, indent: String): String {
        var s = "${indent}when {\n"
        for (v in variants) {
            s += "$indent    ${literal(v.key)} in obj -> $prefix${pascal(v.key)}(json.field(obj, ${literal(v.key)}))\n"
        }
        s += "$indent    else -> throw SerializationException(${literal("none of the $name variants")})\n"
        return s + "$indent}"
    }

    fun keyedEncode(variants: List<Variant>, value: String, prefix: String, indent: String): String {
        var s = "${indent}when ($value) {\n"
        for (v in variants) {
            s += "$indent    is $prefix${pascal(v.key)} -> mapOf(${literal(v.key)} to json.element($value.value))\n"
        }
        return s + "$indent}"
    }

    /** `oneOf` of objects told apart by a constant property (`kind`), each with the same
     * content property (`data`). */
    class Tagged(val tag: String, val content: String, val cases: List<Variant>)

    fun taggedVariants(def: JsonObject, path: String): Tagged? {
        val variants = (def["oneOf"] as? JsonArray)?.map { it.obj ?: return null } ?: return null
        if (variants.isEmpty()) return null
        var tagKey: String? = null
        var contentKey: String? = null
        val cases = variants.map { v ->
            val props = v["properties"]?.obj ?: return null
            if (props.size != 2) return null
            val tk = props.entries.firstOrNull { it.value.obj?.get("const").str() != null }?.key ?: return null
            val ck = props.keys.first { it != tk }
            if (tagKey == null) {
                tagKey = tk
                contentKey = ck
            }
            if (tk != tagKey || ck != contentKey) return null
            val t = type(props.getValue(ck), "$path.$ck", qualify = true)
            Variant(props.getValue(tk).obj!!["const"].str()!!, t.text + if (t.nullable) "?" else "", v["description"])
        }
        return Tagged(tagKey!!, contentKey!!, cases)
    }

    /** `oneOf` of objects told apart by a constant property (`kind`), each with its own
     * fields beside it, possibly none. */
    class Internal(val tag: String, val cases: List<Pair<String, JsonObject>>)

    fun internallyTagged(def: JsonObject): Internal? {
        val variants = (def["oneOf"] as? JsonArray)?.map { it.obj ?: return null } ?: return null
        if (variants.isEmpty()) return null
        var tagKey: String? = null
        val cases = variants.map { v ->
            val props = v["properties"]?.obj ?: return null
            val tags = props.entries.filter { it.value.obj?.get("const").str() != null }
            if (tags.size != 1) return null
            val tk = tags[0].key
            if (tagKey == null) tagKey = tk
            if (tk != tagKey) return null
            val required = (v["required"] as? JsonArray)?.mapNotNull { it.str() }.orEmpty()
            if (tk !in required) return null
            tags[0].value.obj!!["const"].str()!! to v
        }
        if (cases.map { it.first }.toSet().size != cases.size) return null
        return Internal(tagKey!!, cases)
    }

    /** The part of a composite type's serializer that reads and writes its shared fields
     * through a surrogate class. */
    fun sharedSurrogate(shared: List<Field>): String {
        if (shared.isEmpty()) return ""
        return "    @Serializable\n    internal data class Shared(\n" + params(shared, "        ", docs = false) + "    )\n\n"
    }

    fun sharedDecode(shared: List<Field>, removed: List<String>): String {
        if (shared.isEmpty()) return ""
        val keys = removed.joinToString(", ") { literal(it) }
        return "            val shared = json.decodeFromJsonElement(Shared.serializer(), JsonObject(obj - setOf($keys)))\n"
    }

    fun sharedArgs(shared: List<Field>): String = shared.joinToString("") { ", ${ident(it.json)} = shared.${ident(it.json)}" }

    fun sharedEncode(shared: List<Field>): String {
        if (shared.isEmpty()) return "            val base = emptyMap<String, JsonElement>()\n"
        val args = shared.joinToString(", ") { "${ident(it.json)} = value.${ident(it.json)}" }
        return "            val base = json.encodeToJsonElement(Shared.serializer(), Shared($args)) as JsonObject\n"
    }

    fun emitDef(name: String, def: JsonObject) {
        stringCases(def)?.let {
            emitStringEnum(name, def["description"], it)
            return
        }
        if (def["oneOf"] != null) {
            val shared = fields(def, name, qualify = true)
            keyedVariants(def, name)?.let { variants ->
                if (shared.isEmpty()) emitKeyedEnum(name, def, variants) else emitKeyedStruct(name, def, shared, variants)
                return
            }
            taggedVariants(def, name)?.let {
                emitTagged(name, def, shared, it)
                return
            }
            if (shared.isEmpty()) {
                internallyTagged(def)?.let {
                    emitInternallyTagged(name, def, it)
                    return
                }
            }
            throw GenError("$name: unsupported oneOf")
        }
        if (def["anyOf"] != null || def["allOf"] != null) throw GenError("$name: unsupported anyOf/allOf")
        val isObject = def["type"].str() == "object" || def["properties"] != null
        if (!isObject) throw GenError("$name: unsupported definition")
        val extra = def["additionalProperties"]
        if ((def["properties"]?.obj?.isEmpty() != false) && extra != null && !(extra is JsonPrimitive && extra.booleanOrNull != null)) {
            out.append(doc(def["description"], ""))
            out.append("typealias $name = ${type(def, name).text}\n\n")
            return
        }
        emitStruct(name, def["description"], fields(def, name))
    }

    fun emitKeyedEnum(name: String, def: JsonObject, variants: List<Variant>) {
        checkVariantNames(name, variants.map { it.key }, setOf("Serializer", "Companion"))
        out.append(doc(def["description"], ""))
        out.append("@Serializable(with = $name.Serializer::class)\n")
        out.append("sealed interface $name {\n")
        out.append(variantClasses(name, variants, "    "))
        out.append("\n    object Serializer : JsonObjectSerializer<$name>(${literal("$PACKAGE.$name")}) {\n")
        out.append("        override fun decode(json: Json, obj: JsonObject): $name =\n")
        out.append(keyedDecode(name, variants, "", "            ") + "\n\n")
        out.append("        override fun encode(json: Json, value: $name): JsonObject = JsonObject(\n")
        out.append(keyedEncode(variants, "value", "", "            ") + ",\n        )\n")
        out.append("    }\n}\n\n")
    }

    /** Shared fields plus one of several single-key forms, as a data class with a
     * `variant`. */
    fun emitKeyedStruct(name: String, def: JsonObject, shared: List<Field>, variants: List<Variant>) {
        checkVariantNames(name, variants.map { it.key }, setOf("Serializer", "Shared", "Variant", "Companion"))
        out.append(doc(def["description"], ""))
        out.append("@Serializable(with = $name.Serializer::class)\n")
        out.append("data class $name(\n")
        out.append("    /** Which of the alternative forms this is. */\n    val variant: Variant,\n")
        out.append(params(shared, "    "))
        out.append(") {\n")
        out.append("    sealed interface Variant {\n")
        out.append(variantClasses("Variant", variants, "        "))
        out.append("    }\n\n")
        out.append(sharedSurrogate(shared))
        out.append("    object Serializer : JsonObjectSerializer<$name>(${literal("$PACKAGE.$name")}) {\n")
        out.append("        override fun decode(json: Json, obj: JsonObject): $name {\n")
        out.append(sharedDecode(shared, variants.map { it.key }))
        out.append("            val variant: Variant = " + keyedDecode(name, variants, "Variant.", "            ").trimStart() + "\n")
        out.append("            return $name(variant = variant${sharedArgs(shared)})\n        }\n\n")
        out.append("        override fun encode(json: Json, value: $name): JsonObject {\n")
        out.append(sharedEncode(shared))
        out.append("            val own: Map<String, JsonElement> = " + keyedEncode(variants, "value.variant", "Variant.", "            ").trimStart() + "\n")
        out.append("            return JsonObject(base + own)\n        }\n    }\n}\n\n")
    }

    fun emitTagged(name: String, def: JsonObject, shared: List<Field>, tagged: Tagged) {
        checkVariantNames(name, tagged.cases.map { it.key }, setOf("Unknown", "Companion"))
        val tag = ident(tagged.tag)
        val content = ident(tagged.content)
        out.append(doc(def["description"], ""))
        out.append("@Serializable(with = $name.Serializer::class)\n")
        out.append("data class $name(\n")
        out.append("    val payload: Payload,\n")
        out.append(params(shared, "    "))
        out.append(") {\n")
        out.append("    sealed interface Payload {\n")
        out.append("        /** The `${tagged.tag}` this payload is sent with. */\n        val $tag: String\n\n")
        for (c in tagged.cases) {
            out.append(doc(c.doc, "        "))
            out.append("        data class ${pascal(c.key)}(val value: ${c.type}) : Payload {\n")
            out.append("            override val $tag: String get() = ${literal(c.key)}\n        }\n\n")
        }
        out.append("        /** A kind this version of the app does not know. */\n")
        out.append("        data class Unknown(override val $tag: String, val $content: JsonElement) : Payload\n    }\n\n")
        out.append(sharedSurrogate(shared))
        out.append("    object Serializer : JsonObjectSerializer<$name>(${literal("$PACKAGE.$name")}) {\n")
        out.append("        override fun decode(json: Json, obj: JsonObject): $name {\n")
        out.append(sharedDecode(shared, listOf(tagged.tag, tagged.content)))
        out.append("            val data = obj[${literal(tagged.content)}] ?: JsonNull\n")
        out.append("            val payload: Payload = when (val kind = json.field<String>(obj, ${literal(tagged.tag)})) {\n")
        for (c in tagged.cases) {
            out.append("                ${literal(c.key)} -> Payload.${pascal(c.key)}(json.decodeFromJsonElement(serializer<${c.type}>(), data))\n")
        }
        out.append("                else -> Payload.Unknown(kind, data)\n            }\n")
        out.append("            return $name(payload = payload${sharedArgs(shared)})\n        }\n\n")
        out.append("        override fun encode(json: Json, value: $name): JsonObject {\n")
        out.append(sharedEncode(shared))
        out.append("            val data: JsonElement = when (val p = value.payload) {\n")
        for (c in tagged.cases) out.append("                is Payload.${pascal(c.key)} -> json.element(p.value)\n")
        out.append("                is Payload.Unknown -> p.$content\n            }\n")
        out.append("            return JsonObject(base + mapOf(${literal(tagged.tag)} to JsonPrimitive(value.payload.$tag), ${literal(tagged.content)} to data))\n")
        out.append("        }\n    }\n}\n\n")
    }

    /** A sealed interface with one class per kind: the tag beside the kind's own fields. */
    fun emitInternallyTagged(name: String, def: JsonObject, tagged: Internal) {
        checkVariantNames(name, tagged.cases.map { it.first }, setOf("Unknown", "Serializer", "Companion"))
        val tag = ident(tagged.tag)
        out.append(doc(def["description"], ""))
        out.append("@Serializable(with = $name.Serializer::class)\n")
        out.append("sealed interface $name {\n")
        out.append("    /** The `${tagged.tag}` this value is sent with. */\n    val $tag: String\n\n")
        val own = tagged.cases.map { (value, v) ->
            val props = v["properties"]!!.obj!!.filterKeys { it != tagged.tag }
            Triple(value, v, fields(JsonObject(v + ("properties" to JsonObject(props))), "$name.${pascal(value)}", qualify = true))
        }
        for ((value, v, fields) in own) {
            out.append(doc(v["description"], "    "))
            if (fields.isEmpty()) {
                out.append("    data object ${pascal(value)} : $name {\n")
            } else {
                out.append("    @Serializable\n    data class ${pascal(value)}(\n")
                out.append(params(fields, "        "))
                out.append("    ) : $name {\n")
            }
            out.append("        override val $tag: String get() = ${literal(value)}\n    }\n\n")
        }
        out.append("    /** A kind this version of the app does not know, as sent. */\n")
        out.append("    data class Unknown(override val $tag: String, val raw: JsonObject) : $name\n\n")
        out.append("    object Serializer : JsonObjectSerializer<$name>(${literal("$PACKAGE.$name")}) {\n")
        out.append("        override fun decode(json: Json, obj: JsonObject): $name = when (val kind = json.field<String>(obj, ${literal(tagged.tag)})) {\n")
        for ((value, _, fields) in own) {
            val v = pascal(value)
            out.append(
                if (fields.isEmpty()) "            ${literal(value)} -> $v\n"
                else "            ${literal(value)} -> json.decodeFromJsonElement($v.serializer(), JsonObject(obj - ${literal(tagged.tag)}))\n",
            )
        }
        out.append("            else -> Unknown(kind, obj)\n        }\n\n")
        out.append("        override fun encode(json: Json, value: $name): JsonObject {\n")
        out.append("            val own: Map<String, JsonElement> = when (value) {\n")
        for ((value, _, fields) in own) {
            val v = pascal(value)
            out.append(
                if (fields.isEmpty()) "                $v -> emptyMap()\n"
                else "                is $v -> json.encodeToJsonElement($v.serializer(), value) as JsonObject\n",
            )
        }
        out.append("                is Unknown -> return value.raw\n            }\n")
        out.append("            return JsonObject(mapOf(${literal(tagged.tag)} to JsonPrimitive(value.$tag)) + own)\n")
        out.append("        }\n    }\n}\n\n")
    }

    fun generate(): String {
        out.setLength(0)
        out.append("// Generated by schema-gen from crates/control/schema/control.json.\n")
        out.append("// Do not edit; run `./gradlew generateSchema` in apps/android after the schema changes.\n")
        out.append("// Schema SHA-256: $schemaHash\n")
        out.append("@file:Suppress(\"ktlint\", \"RedundantVisibilityModifier\", \"unused\")\n\n")
        out.append("package $PACKAGE\n\n")
        for (i in listOf(
            "kotlinx.serialization.SerialName", "kotlinx.serialization.Serializable",
            "kotlinx.serialization.SerializationException", "kotlinx.serialization.json.Json",
            "kotlinx.serialization.json.JsonElement", "kotlinx.serialization.json.JsonNull",
            "kotlinx.serialization.json.JsonObject", "kotlinx.serialization.json.JsonPrimitive",
            "kotlinx.serialization.serializer",
        )) out.append("import $i\n")
        out.append("\n")
        for (name in defs.keys.sorted()) {
            if (name == "Message") continue
            emitDef(name, defs.getValue(name))
        }
        val levels = methods.mapNotNull { it["level"].str() }.toSet().sorted()
        emitStringEnum("Level", JsonPrimitive("Operation level a method needs, as declared by the daemon."), levels.map { Case(it, null) })
        out.append("/** Every control method with its parameters and result. */\n")
        out.append("object Methods {\n")
        for (m in methods) {
            val name = m["name"].str() ?: throw GenError("x-methods entry without name")
            val level = m["level"].str() ?: throw GenError("x-methods entry without level")
            val p = type(m["params"] ?: JsonPrimitive(true), "$name.params")
            val r = type(m["result"] ?: JsonPrimitive(true), "$name.result")
            val pt = p.text + if (p.nullable) "?" else ""
            val rt = r.text + if (r.nullable) "?" else ""
            out.append(doc(m["description"], "    "))
            out.append("    /** `$name`, level `$level`. */\n")
            out.append("    val ${ident(name)}: RpcMethod<$pt, $rt> =\n")
            out.append("        RpcMethod(${literal(name)}, Level.${pascal(level)}, serializer<$pt>(), serializer<$rt>())\n\n")
        }
        out.append("    /** Every method name, in schema order. */\n")
        out.append("    val names: List<String> = listOf(\n")
        for (m in methods) out.append("        ${literal(m["name"].str()!!)},\n")
        out.append("    )\n}\n")
        return out.toString()
    }
}

fun main(args: Array<String>) {
    fun arg(name: String): String {
        val i = args.indexOf(name)
        if (i < 0 || i + 1 >= args.size) {
            System.err.println("usage: schema-gen --schema <control.json> --out <Schema.gen.kt> [--check]")
            exitProcess(2)
        }
        return args[i + 1]
    }
    val schemaFile = File(arg("--schema"))
    val outFile = File(arg("--out"))
    try {
        val bytes = schemaFile.readBytes()
        val schema = Json.parseToJsonElement(bytes.decodeToString()).obj ?: throw GenError("schema is not an object")
        // Recorded in the file so the repository's checks see a stale file without a JVM.
        val hash = java.security.MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }
        val text = Generator(schema, hash).generate()
        if ("--check" in args) {
            val current = if (outFile.exists()) outFile.readText() else ""
            if (current != text) {
                System.err.println("${outFile.path} is out of date; run `./gradlew generateSchema` in apps/android.")
                exitProcess(1)
            }
        } else {
            outFile.writeText(text)
        }
    } catch (e: GenError) {
        System.err.println("schema-gen: ${e.message}")
        exitProcess(1)
    }
}
