package app.vinile.ui

import android.util.Size
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import androidx.camera.core.Preview
import androidx.camera.core.resolutionselector.ResolutionSelector
import androidx.camera.core.resolutionselector.ResolutionStrategy
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.lifecycle.awaitInstance
import androidx.camera.view.PreviewView
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.NotFoundException
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.ReaderException
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import java.util.concurrent.Executors
import kotlinx.coroutines.awaitCancellation

/** Reads QR codes, from the brightness of a picture alone. */
class Reader {
    private val zxing = QRCodeReader()
    private val hints = mapOf(DecodeHintType.TRY_HARDER to true, DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE))

    /** `stride`: bytes from one line to the next. */
    fun read(light: ByteArray, stride: Int, width: Int, height: Int): String? = try {
        val picture = PlanarYUVLuminanceSource(light, stride, height, 0, 0, width, height, false)
        zxing.decode(BinaryBitmap(HybridBinarizer(picture)), hints).text
    } catch (_: NotFoundException) {
        null
    } catch (_: ReaderException) {
        // (Half of one, or too blurred.)
        null
    } finally {
        zxing.reset()
    }
}

private class Frames(private val found: (String) -> Unit) : ImageAnalysis.Analyzer {
    private val reader = Reader()
    private var light = ByteArray(0)

    override fun analyze(image: ImageProxy) = image.use {
        val y = it.planes[0]
        val n = y.buffer.remaining()
        // (The last line ends where its picture does, not at the stride.)
        if (light.size < y.rowStride * it.height) light = ByteArray(y.rowStride * it.height)
        y.buffer.get(light, 0, n)
        reader.read(light, y.rowStride, it.width, it.height)?.let(found)
        Unit
    }
}

/** What the camera sees. `found` hears every code, again and again, on the main thread. */
@Composable
fun Scanner(modifier: Modifier = Modifier, failed: () -> Unit, found: (String) -> Unit) {
    val context = LocalContext.current
    val owner = LocalLifecycleOwner.current
    val hear by rememberUpdatedState(found)
    val fail by rememberUpdatedState(failed)
    val view = remember { PreviewView(context).apply { implementationMode = PreviewView.ImplementationMode.COMPATIBLE } }
    LaunchedEffect(owner) {
        val thread = Executors.newSingleThreadExecutor()
        val camera = try {
            ProcessCameraProvider.awaitInstance(context)
        } catch (_: Exception) {
            thread.shutdown()
            fail()
            return@LaunchedEffect
        }
        try {
            val preview = Preview.Builder().build().also { it.surfaceProvider = view.surfaceProvider }
            val size = ResolutionSelector.Builder()
                .setResolutionStrategy(ResolutionStrategy(Size(1280, 720), ResolutionStrategy.FALLBACK_RULE_CLOSEST_HIGHER_THEN_LOWER)).build()
            val frames = ImageAnalysis.Builder().setResolutionSelector(size).setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST).build()
            frames.setAnalyzer(thread, Frames { code -> view.post { hear(code) } })
            camera.unbindAll()
            camera.bindToLifecycle(owner, CameraSelector.DEFAULT_BACK_CAMERA, preview, frames)
            awaitCancellation()
        } catch (_: IllegalArgumentException) {
            // No camera at the back.
            fail()
        } finally {
            camera.unbindAll()
            thread.shutdown()
        }
    }
    AndroidView({ view }, modifier)
}
