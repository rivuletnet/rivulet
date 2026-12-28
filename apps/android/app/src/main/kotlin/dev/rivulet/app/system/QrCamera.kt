package dev.rivulet.app.system

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.ImageFormat
import android.graphics.Matrix
import android.graphics.RectF
import android.graphics.SurfaceTexture
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.hardware.camera2.params.OutputConfiguration
import android.hardware.camera2.params.SessionConfiguration
import android.media.ImageReader
import android.os.Handler
import android.os.HandlerThread
import android.util.Size
import android.view.Surface
import android.view.TextureView
import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.ReaderException
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader

/** Reads QR codes from the brightness of a camera picture; the way it is turned does not matter. */
class QrReader {
    private val reader = QRCodeReader()
    private val hints = mapOf(DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE), DecodeHintType.TRY_HARDER to true)

    /** The text of the code in a picture of [width] by [height], its rows [stride] bytes apart;
     * null when there is none. */
    fun read(luminance: ByteArray, stride: Int, width: Int, height: Int): String? = try {
        reader.decode(BinaryBitmap(HybridBinarizer(PlanarYUVLuminanceSource(luminance, stride, height, 0, 0, width, height, false))), hints).text
    } catch (_: ReaderException) {
        null
    } finally {
        reader.reset()
    }
}

/**
 * The back camera shown on [view] while the page is there, and every QR code it sees given to
 * [found] on the main thread. The platform's own camera interface: it needs no Google services.
 * [failed] when the camera cannot be used (another app has it, or there is none).
 */
class QrCamera(private val context: Context, private val view: TextureView, private val found: (String) -> Unit, private val failed: () -> Unit) {
    private val manager = context.getSystemService(CameraManager::class.java)
    private val main = Handler(context.mainLooper)
    private var thread: HandlerThread? = null
    private var handler: Handler? = null
    private var camera: CameraDevice? = null
    private var pictures: ImageReader? = null
    private var preview: Surface? = null
    private var size = Size(1280, 720)
    private var sensorTurn = 90
    private var last: String? = null

    @Volatile private var running = false

    fun start() {
        if (running) return
        running = true
        thread = HandlerThread("qr-camera").also { it.start(); handler = Handler(it.looper) }
        view.surfaceTextureListener = object : TextureView.SurfaceTextureListener {
            override fun onSurfaceTextureAvailable(texture: SurfaceTexture, width: Int, height: Int) = open(texture)

            override fun onSurfaceTextureSizeChanged(texture: SurfaceTexture, width: Int, height: Int) = turn()

            override fun onSurfaceTextureDestroyed(texture: SurfaceTexture): Boolean = true

            override fun onSurfaceTextureUpdated(texture: SurfaceTexture) = Unit
        }
        view.surfaceTexture?.let(::open)
    }

    fun stop() {
        running = false
        view.surfaceTextureListener = null
        camera?.close()
        camera = null
        pictures?.close()
        pictures = null
        preview?.release()
        preview = null
        thread?.quitSafely()
        thread = null
        handler = null
        last = null
    }

    private fun fail() {
        main.post { if (running) failed() }
    }

    /** The permission is asked for before the page shows the camera. */
    @SuppressLint("MissingPermission")
    private fun open(texture: SurfaceTexture) {
        val on = handler ?: return
        if (camera != null) return
        try {
            val ids = manager.cameraIdList
            val id = ids.firstOrNull { manager.getCameraCharacteristics(it)[CameraCharacteristics.LENS_FACING] == CameraCharacteristics.LENS_FACING_BACK }
                ?: ids.firstOrNull() ?: return fail()
            val facts = manager.getCameraCharacteristics(id)
            sensorTurn = facts[CameraCharacteristics.SENSOR_ORIENTATION] ?: 90
            size = facts[CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP]?.getOutputSizes(ImageFormat.YUV_420_888)?.let(::choose) ?: size
            texture.setDefaultBufferSize(size.width, size.height)
            turn()
            manager.openCamera(
                id,
                object : CameraDevice.StateCallback() {
                    override fun onOpened(device: CameraDevice) {
                        if (!running) return device.close()
                        camera = device
                        runCatching { show(device, texture, facts, on) }.onFailure { fail() }
                    }

                    override fun onDisconnected(device: CameraDevice) {
                        device.close()
                        fail()
                    }

                    override fun onError(device: CameraDevice, error: Int) {
                        device.close()
                        fail()
                    }
                },
                on,
            )
        } catch (_: Exception) {
            // Another app holds it, or a policy forbids it.
            fail()
        }
    }

    private fun show(device: CameraDevice, texture: SurfaceTexture, facts: CameraCharacteristics, on: Handler) {
        val shown = Surface(texture).also { preview = it }
        val reader = QrReader()
        var next = 0L
        var bytes = ByteArray(0)
        val images = ImageReader.newInstance(size.width, size.height, ImageFormat.YUV_420_888, 2).also { pictures = it }
        images.setOnImageAvailableListener({ source ->
            val image = runCatching { source.acquireLatestImage() }.getOrNull() ?: return@setOnImageAvailableListener
            image.use {
                val now = System.nanoTime()
                if (!running || now < next) return@use
                val plane = it.planes[0]
                val buffer = plane.buffer
                if (bytes.size < plane.rowStride * it.height) bytes = ByteArray(plane.rowStride * it.height)
                buffer.get(bytes, 0, minOf(buffer.remaining(), bytes.size))
                val text = reader.read(bytes, plane.rowStride, it.width, it.height)
                next = System.nanoTime() + PAUSE_NS
                if (text != null && text != last) {
                    last = text
                    main.post { if (running) found(text) }
                }
            }
        }, on)
        val request = device.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW).apply {
            addTarget(shown)
            addTarget(images.surface)
            val modes = facts[CameraCharacteristics.CONTROL_AF_AVAILABLE_MODES] ?: IntArray(0)
            if (CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE in modes) set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE)
        }
        device.createCaptureSession(
            SessionConfiguration(
                SessionConfiguration.SESSION_REGULAR, listOf(OutputConfiguration(shown), OutputConfiguration(images.surface)), { on.post(it) },
                object : CameraCaptureSession.StateCallback() {
                    override fun onConfigured(session: CameraCaptureSession) {
                        if (running) runCatching { session.setRepeatingRequest(request.build(), null, on) }.onFailure { fail() }
                    }

                    override fun onConfigureFailed(session: CameraCaptureSession) = fail()
                },
            ),
        )
    }

    /** Fills the view with the picture, upright, whichever way the phone is held: the texture
     * already undoes the sensor's own turn. */
    private fun turn() {
        val width = view.width.toFloat()
        val height = view.height.toFloat()
        if (width <= 0 || height <= 0) return
        val rotation = view.display?.rotation ?: Surface.ROTATION_0
        val middle = RectF(0f, 0f, width, height)
        // The picture as it stands on a phone held upright.
        val upright = if (sensorTurn % 180 != 0) Size(size.height, size.width) else size
        val sideways = rotation == Surface.ROTATION_90 || rotation == Surface.ROTATION_270
        val shown = if (sideways) Size(upright.height, upright.width) else upright
        val fill = maxOf(width / shown.width, height / shown.height)
        view.setTransform(
            Matrix().apply {
                postScale(upright.width * fill / width, upright.height * fill / height, middle.centerX(), middle.centerY())
                postRotate(
                    when (rotation) {
                        Surface.ROTATION_90 -> -90f
                        Surface.ROTATION_180 -> 180f
                        Surface.ROTATION_270 -> 90f
                        else -> 0f
                    },
                    middle.centerX(), middle.centerY(),
                )
            },
        )
    }

    companion object {
        /** Between two looks; a code held in front is read at once all the same. */
        private const val PAUSE_NS = 80_000_000L

        /** The size nearest to 1280 × 720: enough for a code that fills a third of the picture. */
        fun choose(sizes: Array<Size>): Size? = sizes.minByOrNull { kotlin.math.abs(it.width.toLong() * it.height - 1280L * 720) }
    }
}
