package dev.rivulet.control

import kotlinx.serialization.KSerializer
import kotlinx.serialization.SerializationException
import kotlinx.serialization.descriptors.PrimitiveKind
import kotlinx.serialization.descriptors.PrimitiveSerialDescriptor
import kotlinx.serialization.descriptors.SerialDescriptor
import kotlinx.serialization.descriptors.buildClassSerialDescriptor
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonDecoder
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonEncoder
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.doubleOrNull
import kotlinx.serialization.json.longOrNull
import kotlinx.serialization.serializer

/**
 * How the app reads and writes the control protocol: unknown fields are ignored, absent
 * optional fields are left out, fields with a default are always sent (as the macOS App
 * does).
 */
val RivuletJson: Json = Json {
    ignoreUnknownKeys = true
    explicitNulls = false
    encodeDefaults = true
    coerceInputValues = true
}

/** A string enum that keeps values this version does not know (`Unknown`). */
open class StringEnumSerializer<T>(
    name: String,
    private val parse: (String) -> T,
    private val raw: (T) -> String,
) : KSerializer<T> {
    override val descriptor: SerialDescriptor = PrimitiveSerialDescriptor(name, PrimitiveKind.STRING)

    override fun deserialize(decoder: Decoder): T = parse(decoder.decodeString())

    override fun serialize(encoder: Encoder, value: T) = encoder.encodeString(raw(value))
}

/** A type read and written through its JSON object, for the protocol's `oneOf` forms. */
abstract class JsonObjectSerializer<T>(name: String) : KSerializer<T> {
    override val descriptor: SerialDescriptor = buildClassSerialDescriptor(name)

    abstract fun decode(json: Json, obj: JsonObject): T

    abstract fun encode(json: Json, value: T): JsonObject

    override fun deserialize(decoder: Decoder): T {
        val d = decoder as? JsonDecoder ?: throw SerializationException("${descriptor.serialName} is JSON only")
        val element = d.decodeJsonElement()
        val obj = element as? JsonObject ?: throw SerializationException("${descriptor.serialName}: expected an object")
        return decode(d.json, obj)
    }

    override fun serialize(encoder: Encoder, value: T) {
        val e = encoder as? JsonEncoder ?: throw SerializationException("${descriptor.serialName} is JSON only")
        e.encodeJsonElement(encode(e.json, value))
    }
}

/** A field of an object, decoded. */
inline fun <reified T> Json.field(obj: JsonObject, key: String): T =
    decodeFromJsonElement(serializer<T>(), obj[key] ?: JsonNull)

inline fun <reified T> Json.element(value: T): JsonElement = encodeToJsonElement(serializer<T>(), value)

// Reading free-form JSON (the configuration, its schema) the way the macOS App's
// `JSONValue` does.

operator fun JsonElement?.get(key: String): JsonElement? = (this as? JsonObject)?.get(key)

operator fun JsonElement?.get(index: Int): JsonElement? = (this as? JsonArray)?.getOrNull(index)

val JsonElement?.string: String? get() = (this as? JsonPrimitive)?.takeIf { it.isString }?.content

val JsonElement?.boolean: Boolean? get() = (this as? JsonPrimitive)?.takeIf { !it.isString }?.booleanOrNull

val JsonElement?.long: Long? get() = (this as? JsonPrimitive)?.takeIf { !it.isString }?.let { it.longOrNull ?: it.doubleOrNull?.toLong() }

val JsonElement?.double: Double? get() = (this as? JsonPrimitive)?.takeIf { !it.isString }?.doubleOrNull

val JsonElement?.array: List<JsonElement>? get() = this as? JsonArray

val JsonElement?.obj: JsonObject? get() = this as? JsonObject

/** Builders for sample data and tests. */
fun json(vararg pairs: Pair<String, Any?>): JsonObject = JsonObject(pairs.associate { it.first to toJson(it.second) })

fun toJson(value: Any?): JsonElement = when (value) {
    null -> JsonNull
    is JsonElement -> value
    is String -> JsonPrimitive(value)
    is Number -> JsonPrimitive(value)
    is Boolean -> JsonPrimitive(value)
    is List<*> -> JsonArray(value.map(::toJson))
    is Map<*, *> -> JsonObject(value.entries.associate { it.key as String to toJson(it.value) })
    else -> throw IllegalArgumentException("not JSON: $value")
}
