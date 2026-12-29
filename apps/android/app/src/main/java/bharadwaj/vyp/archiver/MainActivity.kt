package bharadwaj.vyp.archiver

import android.content.Context
import android.content.Intent
import android.graphics.BitmapFactory
import android.net.Uri
import android.content.ContentValues
import android.os.Environment
import android.provider.MediaStore
import android.os.Build
import android.os.Bundle
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import android.widget.MediaController
import android.widget.VideoView
import androidx.compose.ui.viewinterop.AndroidView
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.InsertDriveFile
import androidx.compose.material.icons.automirrored.filled.OpenInNew
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.content.FileProvider
import androidx.documentfile.provider.DocumentFile
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.vyp_ffi.*
import java.io.File
import kotlin.math.ceil
import kotlin.math.roundToInt

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val initialUri = if (intent?.action == Intent.ACTION_VIEW) intent.data else null
        val sharedUris: List<Uri> = when (intent?.action) {
            Intent.ACTION_SEND -> {
                @Suppress("DEPRECATION")
                listOfNotNull(intent.getParcelableExtra(Intent.EXTRA_STREAM))
            }
            Intent.ACTION_SEND_MULTIPLE -> {
                @Suppress("DEPRECATION")
                intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM) ?: emptyList()
            }
            else -> emptyList()
        }
        setContent {
            val prefs = remember { getSharedPreferences("vyp_prefs", Context.MODE_PRIVATE) }
            var themeMode by remember { mutableStateOf(prefs.getString("theme_mode", "system") ?: "system") }
            var dynamicColor by remember { mutableStateOf(prefs.getBoolean("dynamic_color", true)) }
            VypExpressiveTheme(themeMode = themeMode, dynamicColor = dynamicColor) {
                VypAppScreen(
                    initialUri = initialUri,
                    sharedUris = sharedUris,
                    themeMode = themeMode,
                    onThemeModeChange = { m ->
                        themeMode = m
                        prefs.edit().putString("theme_mode", m).apply()
                    },
                    dynamicColor = dynamicColor,
                    onDynamicColorChange = { d ->
                        dynamicColor = d
                        prefs.edit().putBoolean("dynamic_color", d).apply()
                    }
                )
            }
        }
    }
}

@Composable
fun VypExpressiveTheme(
    themeMode: String = "system",
    dynamicColor: Boolean = true,
    content: @Composable () -> Unit
) {
    val dark = when (themeMode) {
        "dark" -> true
        "light" -> false
        else -> isSystemInDarkTheme()
    }
    val context = LocalContext.current
    val scheme = when {
        dynamicColor && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S -> {
            if (dark) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
        }
        dark -> darkColorScheme()
        else -> lightColorScheme()
    }
    MaterialTheme(
        colorScheme = scheme,
        shapes = Shapes(
            small = RoundedCornerShape(12.dp),
            medium = RoundedCornerShape(20.dp),
            large = RoundedCornerShape(28.dp),
            extraLarge = RoundedCornerShape(32.dp)
        ),
        content = content
    )
}

enum class EntryFilter(val label: String) {
    ALL("All"),
    IMAGES("Images"),
    MEDIA("Media"),
    DOCS("Docs"),
    FOLDERS("Folders")
}

private fun EntryFilter.matches(entry: FfiEntrySummary): Boolean {
    val ext = entry.path.substringAfterLast('.', "").lowercase()
    return when (this) {
        EntryFilter.ALL -> true
        EntryFilter.FOLDERS -> entry.isDirectory
        EntryFilter.IMAGES -> !entry.isDirectory && ext in setOf("jpg", "jpeg", "png", "heic", "webp", "gif", "svg")
        EntryFilter.MEDIA -> !entry.isDirectory && ext in setOf("mov", "mp4", "m4v", "mkv", "mp3", "m4a", "opus", "wav", "flac")
        EntryFilter.DOCS -> !entry.isDirectory && ext in setOf("pdf", "txt", "md", "csv", "json", "doc", "docx", "xml")
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun VypAppScreen(
    initialUri: Uri?,
    sharedUris: List<Uri>,
    themeMode: String,
    onThemeModeChange: (String) -> Unit,
    dynamicColor: Boolean,
    onDynamicColorChange: (Boolean) -> Unit
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val haptics = LocalHapticFeedback.current
    val snackbarHostState = remember { SnackbarHostState() }
    val scrollBehavior = TopAppBarDefaults.pinnedScrollBehavior()

    var workingArchiveFile by remember { mutableStateOf<File?>(null) }
    var sourceUri by remember { mutableStateOf<Uri?>(null) }
    var displayName by remember { mutableStateOf<String?>(null) }
    var inspectResult by remember { mutableStateOf<FfiInspectResult?>(null) }
    var activePassword by remember { mutableStateOf<String?>(null) }
    var activeSecretKey by remember { mutableStateOf<String?>(null) }

    var isBusy by remember { mutableStateOf(false) }
    var progressFraction by remember { mutableStateOf<Float?>(null) }
    var progressLabel by remember { mutableStateOf("") }
    var activeCancelToken by remember { mutableStateOf<VypCancelToken?>(null) }

    var selectedFilter by remember { mutableStateOf(EntryFilter.ALL) }
    var searchQuery by remember { mutableStateOf("") }
    var navTab by remember { mutableIntStateOf(0) } // 0 = Archive, 1 = Transfer, 2 = Settings
    val prefs = remember { context.getSharedPreferences("vyp_prefs", Context.MODE_PRIVATE) }
    var defaultCompression by remember { mutableIntStateOf(prefs.getInt("compression", 3)) }
    var defaultOverwrite by remember { mutableStateOf(prefs.getString("overwrite", "overwrite") ?: "overwrite") }

    // Bottom sheets & dialogs
    var showCreateSheet by remember { mutableStateOf(false) }
    var pendingCreateConfig by remember { mutableStateOf<FfiCreateConfig?>(null) }
    var showUnlockSheet by remember { mutableStateOf(false) }
    var pendingUnlockFile by remember { mutableStateOf<File?>(null) }
    var showInfoSheet by remember { mutableStateOf(false) }
    var showRekeySheet by remember { mutableStateOf(false) }
    var showUpdateSheet by remember { mutableStateOf(false) }
    var showOnboarding by remember { mutableStateOf(!prefs.getBoolean("onboarding_done", false)) }
    var pendingShareUris by remember { mutableStateOf(sharedUris) }
    var showQrSheet by remember { mutableStateOf(false) }
    var showKeypairSheet by remember { mutableStateOf(false) }
    var previewFileState by remember { mutableStateOf<Pair<FfiEntrySummary, File>?>(null) }

    fun showMessage(msg: String) {
        scope.launch { snackbarHostState.showSnackbar(msg) }
    }

    val exportZipLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.CreateDocument("application/zip")
    ) { uri ->
        val arch = workingArchiveFile ?: return@rememberLauncherForActivityResult
        uri ?: return@rememberLauncherForActivityResult
        val token = VypCancelToken()
        activeCancelToken = token
        isBusy = true
        progressFraction = 0f
        progressLabel = "Exporting ZIP…"
        val listener = object : VypProgressListener {
            override fun onProgress(completed: ULong, total: ULong, label: String) {
                scope.launch {
                    progressFraction = if (total > 0u) completed.toFloat() / total.toFloat() else null
                    progressLabel = "Exporting $label ($completed/$total)"
                }
            }
        }
        scope.launch {
            try {
                val count = withContext(Dispatchers.IO) {
                    val tmpZip = File(context.cacheDir, "export_${System.currentTimeMillis()}.zip")
                    val n = exportToZipWithProgress(
                        arch.absolutePath,
                        tmpZip.absolutePath,
                        activePassword,
                        activeSecretKey,
                        token,
                        listener
                    )
                    context.contentResolver.openOutputStream(uri, "wt")?.use { out ->
                        tmpZip.inputStream().use { it.copyTo(out) }
                    }
                    tmpZip.delete()
                    n
                }
                showMessage("Exported $count item(s) as .zip")
            } catch (e: Exception) {
                showMessage(e.message ?: "ZIP export failed")
            } finally {
                isBusy = false
                progressFraction = null
                activeCancelToken = null
            }
        }
    }

    fun syncBackToSourceUri() {
        val f = workingArchiveFile ?: return
        val uri = sourceUri ?: return
        scope.launch(Dispatchers.IO) {
            runCatching {
                context.contentResolver.openOutputStream(uri, "wt")?.use { out ->
                    f.inputStream().use { inp -> inp.copyTo(out) }
                }
            }
        }
    }

    fun openLocalArchive(file: File, name: String, pw: String? = null, sk: String? = null) {
        isBusy = true
        progressFraction = null
        scope.launch {
            try {
                val res = withContext(Dispatchers.IO) {
                    inspectArchive(file.absolutePath, pw, sk)
                }
                workingArchiveFile = file
                displayName = name
                inspectResult = res
                activePassword = pw
                activeSecretKey = sk
                selectedFilter = EntryFilter.ALL
                searchQuery = ""
            } catch (_: VypFfiException.Auth) {
                pendingUnlockFile = file
                displayName = name
                showUnlockSheet = true
            } catch (e: Exception) {
                showMessage(e.message ?: "Could not open archive")
            } finally {
                isBusy = false
            }
        }
    }

    val importZipLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.OpenDocument()
    ) { uri ->
        uri ?: return@rememberLauncherForActivityResult
        scope.launch {
            isBusy = true
            progressLabel = "Importing .zip…"
            try {
                val outVyp = withContext(Dispatchers.IO) {
                    val tmpZip = copyUriToCache(context, uri, "import_${System.currentTimeMillis()}.zip")
                        ?: throw IllegalStateException("Could not read ZIP")
                    val dst = File(context.cacheDir, "imported_${System.currentTimeMillis()}.vyp")
                    val cfg = FfiCreateConfig(
                        cipherSuite = FfiCipherSuite.NONE,
                        password = null,
                        recipientPublicKeys = emptyList(),
                        compressionLevel = defaultCompression
                    )
                    importZip(tmpZip.absolutePath, dst.absolutePath, cfg)
                    tmpZip.delete()
                    dst
                }
                sourceUri = null
                navTab = 0
                openLocalArchive(outVyp, (queryDisplayName(context, uri) ?: "Imported").removeSuffix(".zip") + ".vyp")
            } catch (e: Exception) {
                isBusy = false
                showMessage(e.message ?: "ZIP import failed")
            }
        }
    }

    LaunchedEffect(sharedUris) {
        if (sharedUris.isNotEmpty()) {
            pendingShareUris = sharedUris
            showCreateSheet = true
        }
    }

    val openArchiveLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.OpenDocument()
    ) { uri ->
        uri ?: return@rememberLauncherForActivityResult
        val name = queryDisplayName(context, uri) ?: "Archive.vyp"
        scope.launch {
            isBusy = true
            progressFraction = 0f
            progressLabel = "Loading $name…"
            val copied = withContext(Dispatchers.IO) {
                copyUriToCacheFast(
                    context = context,
                    uri = uri,
                    fallbackName = "current_${System.currentTimeMillis()}.vyp",
                    isCancelled = { false },
                    onProgress = { done, total ->
                        scope.launch {
                            progressFraction = if (total > 0L) (done.toFloat() / total.toFloat()).coerceIn(0f, 1f) else null
                            progressLabel = if (total > 0L) {
                                "Loading $name (${formatBytes(done.toULong())} / ${formatBytes(total.toULong())})"
                            } else {
                                "Loading $name (${formatBytes(done.toULong())})"
                            }
                        }
                    }
                )
            }
            progressFraction = null
            if (copied != null) {
                sourceUri = uri
                openLocalArchive(copied, name)
            } else {
                isBusy = false
                showMessage("Could not read file")
            }
        }
    }

    val createArchiveLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.CreateDocument("application/octet-stream")
    ) { uri ->
        val cfg = pendingCreateConfig ?: return@rememberLauncherForActivityResult
        uri ?: return@rememberLauncherForActivityResult
        scope.launch {
            isBusy = true
            try {
                val localFile = File(context.cacheDir, "created_${System.currentTimeMillis()}.vyp")
                val shareCopy = pendingShareUris
                pendingShareUris = emptyList()
                withContext(Dispatchers.IO) {
                    createArchive(localFile.absolutePath, cfg)
                    if (shareCopy.isNotEmpty()) {
                        val tempDir = File(context.cacheDir, "share_stage_${System.currentTimeMillis()}")
                        tempDir.mkdirs()
                        val paths = shareCopy.mapNotNull { u ->
                            val nm = queryDisplayName(context, u) ?: "file"
                            val dst = File(tempDir, nm)
                            context.contentResolver.openInputStream(u)?.use { inp ->
                                dst.outputStream().use { out -> inp.copyTo(out) }
                            }
                            dst.absolutePath
                        }
                        if (paths.isNotEmpty()) {
                            addPaths(localFile.absolutePath, paths, cfg.password, null, cfg.compressionLevel)
                        }
                        tempDir.deleteRecursively()
                    }
                    context.contentResolver.openOutputStream(uri, "wt")?.use { out ->
                        localFile.inputStream().use { it.copyTo(out) }
                    }
                }
                sourceUri = uri
                haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                openLocalArchive(
                    localFile,
                    queryDisplayName(context, uri) ?: "Archive.vyp",
                    pw = cfg.password
                )
            } catch (e: Exception) {
                isBusy = false
                showMessage(e.message ?: "Create failed")
            }
        }
    }

    val addFilesLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.OpenMultipleDocuments()
    ) { uris ->
        val arch = workingArchiveFile ?: return@rememberLauncherForActivityResult
        if (uris.isEmpty()) return@rememberLauncherForActivityResult
        val token = VypCancelToken()
        activeCancelToken = token
        isBusy = true
        progressFraction = 0f
        progressLabel = "Preparing ${uris.size} file(s)…"
        val listener = object : VypProgressListener {
            override fun onProgress(completed: ULong, total: ULong, label: String) {
                scope.launch {
                    progressFraction = if (total > 0u) completed.toFloat() / total.toFloat() else null
                    progressLabel = "Adding $label ($completed/$total)"
                }
            }
        }
        scope.launch {
            try {
                withContext(Dispatchers.IO) {
                    val tempDir = File(context.cacheDir, "add_stage_${System.currentTimeMillis()}")
                    tempDir.mkdirs()
                    val paths = uris.mapNotNull { u ->
                        val name = queryDisplayName(context, u) ?: "file"
                        val dst = File(tempDir, name)
                        context.contentResolver.openInputStream(u)?.use { inp ->
                            dst.outputStream().use { out -> inp.copyTo(out) }
                        }
                        dst.absolutePath
                    }
                    addPathsWithProgress(
                        arch.absolutePath,
                        paths,
                        activePassword,
                        activeSecretKey,
                        3,
                        token,
                        listener
                    )
                    tempDir.deleteRecursively()
                }
                syncBackToSourceUri()
                haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                openLocalArchive(arch, displayName ?: "Archive.vyp", activePassword, activeSecretKey)
                showMessage("Added ${uris.size} file(s)")
            } catch (e: Exception) {
                isBusy = false
                showMessage(e.message ?: "Add failed")
            } finally {
                progressFraction = null
                activeCancelToken = null
            }
        }
    }

    val extractTreeLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.OpenDocumentTree()
    ) { treeUri ->
        val arch = workingArchiveFile ?: return@rememberLauncherForActivityResult
        treeUri ?: return@rememberLauncherForActivityResult
        val token = VypCancelToken()
        activeCancelToken = token
        isBusy = true
        progressFraction = 0f
        progressLabel = "Extracting…"
        val listener = object : VypProgressListener {
            override fun onProgress(completed: ULong, total: ULong, label: String) {
                scope.launch {
                    progressFraction = if (total > 0u) completed.toFloat() / total.toFloat() else null
                    progressLabel = "Extracting $label ($completed/$total)"
                }
            }
        }
        scope.launch {
            try {
                val count = withContext(Dispatchers.IO) {
                    val stage = File(context.cacheDir, "extract_${System.currentTimeMillis()}")
                    stage.mkdirs()
                    val extracted = extractArchiveWithProgress(
                        arch.absolutePath,
                        stage.absolutePath,
                        null,
                        activePassword,
                        activeSecretKey,
                        FfiOverwritePolicy.OVERWRITE,
                        token,
                        listener
                    )
                    val rootDoc = DocumentFile.fromTreeUri(context, treeUri)
                        ?: throw IllegalStateException("Invalid destination folder")
                    copyDirectoryToDocumentTree(context, stage, rootDoc)
                    stage.deleteRecursively()
                    extracted.size
                }
                haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                showMessage("Extracted $count item(s)")
            } catch (e: Exception) {
                showMessage(e.message ?: "Extraction failed")
            } finally {
                isBusy = false
                progressFraction = null
                activeCancelToken = null
            }
        }
    }

    LaunchedEffect(initialUri) {
        if (initialUri != null) {
            val name = queryDisplayName(context, initialUri) ?: "Archive.vyp"
            isBusy = true
            progressFraction = 0f
            progressLabel = "Loading $name…"
            val copied = withContext(Dispatchers.IO) {
                copyUriToCacheFast(
                    context = context,
                    uri = initialUri,
                    fallbackName = "opened_${System.currentTimeMillis()}.vyp",
                    isCancelled = { false },
                    onProgress = { done, total ->
                        scope.launch {
                            progressFraction = if (total > 0L) (done.toFloat() / total.toFloat()).coerceIn(0f, 1f) else null
                            progressLabel = "Loading $name (${formatBytes(done.toULong())})"
                        }
                    }
                )
            }
            progressFraction = null
            if (copied != null) {
                sourceUri = initialUri
                openLocalArchive(copied, name)
            } else {
                isBusy = false
            }
        }
    }

    BackHandler(enabled = inspectResult != null) {
        inspectResult = null
        workingArchiveFile = null
        sourceUri = null
        activePassword = null
        activeSecretKey = null
    }

    Scaffold(
        modifier = Modifier.nestedScroll(scrollBehavior.nestedScrollConnection),
        containerColor = MaterialTheme.colorScheme.surface,
        snackbarHost = { SnackbarHost(snackbarHostState) },
        topBar = {
            TopAppBar(
                scrollBehavior = scrollBehavior,
                colors = TopAppBarDefaults.topAppBarColors(
                    containerColor = MaterialTheme.colorScheme.surface,
                    scrolledContainerColor = MaterialTheme.colorScheme.surfaceContainer
                ),
                title = {
                    Column {
                        Text(
                            text = displayName ?: if (navTab == 1) "Settings" else "VYP",
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                        inspectResult?.summary?.let { sum ->
                            Text(
                                text = "${if (sum.encrypted) "Protected" else "Unprotected"} • ${sum.entryCount} items • ${formatBytes(sum.totalOriginalBytes)}",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant
                            )
                        }
                    }
                },
                navigationIcon = {
                    if (inspectResult != null) {
                        IconButton(onClick = {
                            inspectResult = null
                            workingArchiveFile = null
                            sourceUri = null
                            activePassword = null
                            activeSecretKey = null
                        }) {
                            Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Close archive")
                        }
                    }
                },
                actions = {
                    if (inspectResult != null) {
                        IconButton(onClick = { showInfoSheet = true }) {
                            Icon(Icons.Default.Info, contentDescription = "Archive details")
                        }
                    }
                }
            )
        },
        bottomBar = {
            if (inspectResult != null) {
                BottomAppBar(
                    containerColor = MaterialTheme.colorScheme.surfaceContainer,
                    actions = {
                        IconButton(onClick = { extractTreeLauncher.launch(null) }) {
                            Icon(Icons.Default.Download, contentDescription = "Extract all")
                        }
                        IconButton(onClick = { showQrSheet = true }) {
                            Icon(Icons.Default.QrCode2, contentDescription = "QR Share")
                        }
                        IconButton(onClick = {
                            workingArchiveFile?.let { shareFile(context, it, displayName ?: "Archive.vyp") }
                        }) {
                            Icon(Icons.Default.Share, contentDescription = "Share archive")
                        }
                    },
                    floatingActionButton = {
                        ExtendedFloatingActionButton(
                            onClick = { addFilesLauncher.launch(arrayOf("*/*")) },
                            icon = { Icon(Icons.Default.Add, contentDescription = null) },
                            text = { Text("Add Files") },
                            shape = RoundedCornerShape(20.dp)
                        )
                    }
                )
            } else {
                NavigationBar(containerColor = MaterialTheme.colorScheme.surfaceContainer) {
                    NavigationBarItem(
                        selected = navTab == 0,
                        onClick = { navTab = 0 },
                        icon = { Icon(Icons.Default.FolderOpen, contentDescription = "Archive") },
                        label = { Text("Archive") }
                    )
                    NavigationBarItem(
                        selected = navTab == 1,
                        onClick = { navTab = 1 },
                        icon = { Icon(Icons.Default.Settings, contentDescription = "Settings") },
                        label = { Text("Settings") }
                    )
                }
            }
        }
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
        ) {
            AnimatedVisibility(
                visible = isBusy,
                enter = fadeIn(spring(stiffness = Spring.StiffnessMediumLow)),
                exit = fadeOut()
            ) {
                Surface(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 16.dp, vertical = 8.dp),
                    shape = RoundedCornerShape(20.dp),
                    color = MaterialTheme.colorScheme.secondaryContainer
                ) {
                    Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                            modifier = Modifier.fillMaxWidth()
                        ) {
                            Text(
                                text = progressLabel.ifEmpty { "Working…" },
                                style = MaterialTheme.typography.labelLarge,
                                color = MaterialTheme.colorScheme.onSecondaryContainer,
                                modifier = Modifier.weight(1f),
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis
                            )
                            if (activeCancelToken != null) {
                                TextButton(onClick = { activeCancelToken?.cancel() }) {
                                    Text("Cancel")
                                }
                            }
                        }
                        val frac = progressFraction
                        if (frac != null) {
                            LinearProgressIndicator(
                                progress = { frac },
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(CircleShape)
                            )
                        } else {
                            LinearProgressIndicator(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(CircleShape)
                            )
                        }
                    }
                }
            }

            if (inspectResult == null) {
                if (navTab == 0) {
                    ExpressiveHomeScreen(
                        onCreate = { showCreateSheet = true },
                        onOpen = { openArchiveLauncher.launch(arrayOf("*/*")) },
                        onReceiveQr = { showQrSheet = true }
                    )
                } else {
                    SettingsTabScreen(
                        themeMode = themeMode,
                        onThemeModeChange = onThemeModeChange,
                        dynamicColor = dynamicColor,
                        onDynamicColorChange = onDynamicColorChange,
                        defaultCompression = defaultCompression,
                        onCompressionChange = { lv ->
                            defaultCompression = lv
                            prefs.edit().putInt("compression", lv).apply()
                        },
                        defaultOverwrite = defaultOverwrite,
                        onOverwriteChange = { ow ->
                            defaultOverwrite = ow
                            prefs.edit().putString("overwrite", ow).apply()
                        },
                        cacheSizeBytes = computeCacheSize(context),
                        onOpenKeypair = { showKeypairSheet = true },
                        onImportZip = { importZipLauncher.launch(arrayOf("application/zip", "application/octet-stream", "*/*")) },
                        onCheckUpdates = { showUpdateSheet = true },
                        onShowOnboarding = { showOnboarding = true },
                        onClearCache = {
                            context.cacheDir.listFiles()?.forEach { it.deleteRecursively() }
                            showMessage("App cache cleared")
                        }
                    )
                }
            } else {
                val filtered = remember(inspectResult, selectedFilter, searchQuery) {
                    inspectResult!!.entries.filter { entry ->
                        selectedFilter.matches(entry) &&
                            (searchQuery.isBlank() || entry.path.contains(searchQuery, ignoreCase = true))
                    }
                }

                // Filter chips + search pill
                OutlinedTextField(
                    value = searchQuery,
                    onValueChange = { searchQuery = it },
                    placeholder = { Text("Search files") },
                    leadingIcon = { Icon(Icons.Default.Search, contentDescription = null) },
                    singleLine = true,
                    shape = CircleShape,
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 16.dp, vertical = 6.dp)
                )

                Row(
                    modifier = Modifier
                        .horizontalScroll(rememberScrollState())
                        .padding(horizontal = 16.dp, vertical = 4.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    EntryFilter.entries.forEach { f ->
                        FilterChip(
                            selected = selectedFilter == f,
                            onClick = { selectedFilter = f },
                            label = { Text(f.label) },
                            shape = CircleShape
                        )
                    }
                }

                ExpressiveEntriesList(
                    entries = filtered,
                    onPreview = { entry ->
                        val arch = workingArchiveFile ?: return@ExpressiveEntriesList
                        if (entry.isDirectory) return@ExpressiveEntriesList
                        isBusy = true
                        progressLabel = "Opening ${entry.path}…"
                        scope.launch {
                            try {
                                val file = withContext(Dispatchers.IO) {
                                    val previewDir = File(context.cacheDir, "preview_${System.currentTimeMillis()}")
                                    previewDir.mkdirs()
                                    val extracted = extractArchive(
                                        arch.absolutePath,
                                        previewDir.absolutePath,
                                        listOf(entry.path),
                                        activePassword,
                                        activeSecretKey,
                                        FfiOverwritePolicy.OVERWRITE
                                    )
                                    File(extracted.first())
                                }
                                previewFileState = entry to file
                            } catch (e: Exception) {
                                showMessage(e.message ?: "Preview failed")
                            } finally {
                                isBusy = false
                            }
                        }
                    },
                    onDelete = { entry ->
                        val arch = workingArchiveFile ?: return@ExpressiveEntriesList
                        isBusy = true
                        progressLabel = "Removing ${entry.path}…"
                        scope.launch {
                            try {
                                withContext(Dispatchers.IO) {
                                    deleteArchiveEntries(
                                        arch.absolutePath,
                                        listOf(entry.path),
                                        activePassword,
                                        activeSecretKey
                                    )
                                }
                                syncBackToSourceUri()
                                openLocalArchive(
                                    arch,
                                    displayName ?: "Archive.vyp",
                                    activePassword,
                                    activeSecretKey
                                )
                                showMessage("Removed ${entry.path}")
                            } catch (e: Exception) {
                                isBusy = false
                                showMessage(e.message ?: "Delete failed")
                            }
                        }
                    }
                )
            }
        }
    }

    if (showCreateSheet) {
        CreateArchiveSheet(
            onDismiss = { showCreateSheet = false },
            onConfirm = { cfg ->
                showCreateSheet = false
                pendingCreateConfig = cfg
                createArchiveLauncher.launch("Archive.vyp")
            }
        )
    }

    if (showUnlockSheet) {
        UnlockSheet(
            onDismiss = { showUnlockSheet = false },
            onUnlock = { pw, sk ->
                showUnlockSheet = false
                pendingUnlockFile?.let {
                    openLocalArchive(it, displayName ?: "Archive.vyp", pw, sk)
                }
            }
        )
    }

    if (showInfoSheet && inspectResult != null) {
        ArchiveInfoSheet(
            summary = inspectResult!!.summary,
            onDismiss = { showInfoSheet = false },
            onSaveToDownloads = {
                showInfoSheet = false
                workingArchiveFile?.let { file ->
                    scope.launch {
                        val saved = withContext(Dispatchers.IO) {
                            saveToPhoneDownloads(context, file, displayName ?: "Archive.vyp")
                        }
                        showMessage(if (saved) "Saved to Phone Downloads" else "Could not save to Downloads")
                    }
                }
            },
            onVerify = {
                val arch = workingArchiveFile ?: return@ArchiveInfoSheet
                showInfoSheet = false
                val token = VypCancelToken()
                activeCancelToken = token
                isBusy = true
                progressFraction = 0f
                progressLabel = "Verifying integrity…"
                val listener = object : VypProgressListener {
                    override fun onProgress(completed: ULong, total: ULong, label: String) {
                        scope.launch {
                            progressFraction = if (total > 0u) completed.toFloat() / total.toFloat() else null
                            progressLabel = "Verifying $label ($completed/$total)"
                        }
                    }
                }
                scope.launch {
                    try {
                        val rep = withContext(Dispatchers.IO) {
                            verifyArchiveWithProgress(
                                arch.absolutePath,
                                activePassword,
                                activeSecretKey,
                                token,
                                listener
                            )
                        }
                        showMessage(if (rep.ok) "All ${rep.checkedEntries} files verified" else rep.message)
                    } catch (e: Exception) {
                        showMessage(e.message ?: "Verification failed")
                    } finally {
                        isBusy = false
                        progressFraction = null
                        activeCancelToken = null
                    }
                }
            },
            onRecompressUltra = {
                val arch = workingArchiveFile ?: return@ArchiveInfoSheet
                showInfoSheet = false
                val token = VypCancelToken()
                activeCancelToken = token
                isBusy = true
                progressFraction = 0f
                progressLabel = "Recompressing Ultra…"
                val listener = object : VypProgressListener {
                    override fun onProgress(completed: ULong, total: ULong, label: String) {
                        scope.launch {
                            progressFraction = if (total > 0u) completed.toFloat() / total.toFloat() else null
                            progressLabel = "Recompressing $label ($completed/$total)"
                        }
                    }
                }
                scope.launch {
                    try {
                        withContext(Dispatchers.IO) {
                            recompressArchiveWithProgress(
                                arch.absolutePath,
                                activePassword,
                                activeSecretKey,
                                19,
                                token,
                                listener
                            )
                        }
                        syncBackToSourceUri()
                        openLocalArchive(arch, displayName ?: "Archive.vyp", activePassword, activeSecretKey)
                        showMessage("Recompressed with Ultra compression")
                    } catch (e: Exception) {
                        isBusy = false
                        showMessage(e.message ?: "Recompress failed")
                    } finally {
                        progressFraction = null
                        activeCancelToken = null
                    }
                }
            },
            onExportZip = {
                showInfoSheet = false
                val base = (displayName ?: "Archive").removeSuffix(".vyp")
                exportZipLauncher.launch("$base.zip")
            },
            onRekey = {
                showInfoSheet = false
                showRekeySheet = true
            },
            onSaveNote = { noteText ->
                val arch = workingArchiveFile ?: return@ArchiveInfoSheet
                scope.launch {
                    try {
                        withContext(Dispatchers.IO) {
                            setArchiveNote(
                                arch.absolutePath,
                                activePassword,
                                activeSecretKey,
                                noteText.trim().takeIf { it.isNotEmpty() }
                            )
                        }
                        syncBackToSourceUri()
                        openLocalArchive(arch, displayName ?: "Archive.vyp", activePassword, activeSecretKey)
                        showMessage("Archive note saved")
                    } catch (e: Exception) {
                        showMessage(e.message ?: "Could not save note")
                    }
                }
            }
        )
    }

    if (showRekeySheet && workingArchiveFile != null) {
        RekeyArchiveSheet(
            onDismiss = { showRekeySheet = false },
            onConfirm = { newCfg ->
                val arch = workingArchiveFile ?: return@RekeyArchiveSheet
                showRekeySheet = false
                val token = VypCancelToken()
                activeCancelToken = token
                isBusy = true
                progressFraction = 0f
                progressLabel = "Updating encryption…"
                val listener = object : VypProgressListener {
                    override fun onProgress(completed: ULong, total: ULong, label: String) {
                        scope.launch {
                            progressFraction = if (total > 0u) completed.toFloat() / total.toFloat() else null
                            progressLabel = "Updating $label ($completed/$total)"
                        }
                    }
                }
                scope.launch {
                    try {
                        withContext(Dispatchers.IO) {
                            rekeyArchiveWithProgress(
                                arch.absolutePath,
                                activePassword,
                                activeSecretKey,
                                newCfg,
                                token,
                                listener
                            )
                        }
                        syncBackToSourceUri()
                        openLocalArchive(arch, displayName ?: "Archive.vyp", newCfg.password, null)
                        showMessage(if (newCfg.cipherSuite == FfiCipherSuite.NONE) "Encryption removed" else "Encryption updated")
                    } catch (e: Exception) {
                        isBusy = false
                        showMessage(e.message ?: "Rekey failed")
                    } finally {
                        progressFraction = null
                        activeCancelToken = null
                    }
                }
            }
        )
    }

    if (showUpdateSheet) {
        UpdateSheet(onDismiss = { showUpdateSheet = false })
    }

    if (showOnboarding) {
        OnboardingDialog(
            starAlreadyDismissed = prefs.getBoolean("star_dismissed", false),
            onComplete = { dismissStar ->
                prefs.edit().apply {
                    putBoolean("onboarding_done", true)
                    if (dismissStar) putBoolean("star_dismissed", true)
                }.apply()
                showOnboarding = false
            }
        )
    }

    if (showQrSheet) {
        QrTransferSheet(
            archiveFile = workingArchiveFile,
            onDismiss = { showQrSheet = false },
            onArchiveReceived = { receivedFile ->
                showQrSheet = false
                sourceUri = null
                openLocalArchive(receivedFile, "Received.vyp")
            }
        )
    }

    if (showKeypairSheet) {
        KeypairSheet(onDismiss = { showKeypairSheet = false })
    }

    previewFileState?.let { (entry, file) ->
        RichPreviewSheet(
            entry = entry,
            file = file,
            onDismiss = {
                file.parentFile?.deleteRecursively()
                previewFileState = null
            }
        )
    }
}

@Composable
fun ExpressiveHomeScreen(
    onCreate: () -> Unit,
    onOpen: () -> Unit,
    onReceiveQr: () -> Unit
) {
    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 20.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(20.dp)
    ) {
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(28.dp),
            color = MaterialTheme.colorScheme.primaryContainer
        ) {
            Column(
                modifier = Modifier.padding(24.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp)
            ) {
                Image(
                    painter = painterResource(R.mipmap.ic_launcher_foreground),
                    contentDescription = "VYP",
                    modifier = Modifier
                        .size(56.dp)
                        .clip(RoundedCornerShape(14.dp))
                )
                Text(
                    text = "Encrypted containers,\neffortless sharing.",
                    style = MaterialTheme.typography.headlineSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = MaterialTheme.colorScheme.onPrimaryContainer
                )
                Text(
                    text = "Pack files with Zstandard compression, protect with passwords or post-quantum keys, and share over local Wi-Fi.",
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onPrimaryContainer.copy(alpha = 0.82f)
                )
            }
        }

        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Button(
                onClick = onCreate,
                shape = CircleShape,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(56.dp)
            ) {
                Icon(Icons.Default.CreateNewFolder, contentDescription = null)
                Spacer(Modifier.width(10.dp))
                Text("Create Archive", style = MaterialTheme.typography.titleMedium)
            }

            FilledTonalButton(
                onClick = onOpen,
                shape = CircleShape,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(54.dp)
            ) {
                Icon(Icons.Default.FolderOpen, contentDescription = null)
                Spacer(Modifier.width(10.dp))
                Text("Open Archive", style = MaterialTheme.typography.titleMedium)
            }

            OutlinedButton(
                onClick = onReceiveQr,
                shape = CircleShape,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(52.dp)
            ) {
                Icon(Icons.Default.QrCodeScanner, contentDescription = null)
                Spacer(Modifier.width(10.dp))
                Text("Scan QR to Receive", style = MaterialTheme.typography.titleMedium)
            }
        }
    }
}

@Composable
fun ExpressiveEntriesList(
    entries: List<FfiEntrySummary>,
    onPreview: (FfiEntrySummary) -> Unit,
    onDelete: (FfiEntrySummary) -> Unit
) {
    if (entries.isEmpty()) {
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            Text("No matching items", color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        return
    }
    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp)
    ) {
        items(entries, key = { it.entryId.toLong() }) { entry ->
            Surface(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(22.dp))
                    .clickable { onPreview(entry) },
                shape = RoundedCornerShape(22.dp),
                color = MaterialTheme.colorScheme.surfaceContainerLow
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 16.dp, vertical = 14.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(14.dp)
                ) {
                    Surface(
                        shape = RoundedCornerShape(14.dp),
                        color = if (entry.isDirectory)
                            MaterialTheme.colorScheme.primaryContainer
                        else
                            MaterialTheme.colorScheme.surfaceContainerHighest,
                        modifier = Modifier.size(44.dp)
                    ) {
                        Box(contentAlignment = Alignment.Center) {
                            Icon(
                                imageVector = iconForEntry(entry),
                                contentDescription = null,
                                tint = if (entry.isDirectory)
                                    MaterialTheme.colorScheme.onPrimaryContainer
                                else
                                    MaterialTheme.colorScheme.onSurfaceVariant
                            )
                        }
                    }

                    Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(
                            text = entry.path,
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = FontWeight.Medium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                        Text(
                            text = entryDetailSubtitle(entry),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant
                        )
                    }

                    IconButton(onClick = { onDelete(entry) }) {
                        Icon(
                            Icons.Default.DeleteOutline,
                            contentDescription = "Remove ${entry.path}",
                            tint = MaterialTheme.colorScheme.onSurfaceVariant
                        )
                    }
                }
            }
        }
    }
}

private fun iconForEntry(entry: FfiEntrySummary): ImageVector {
    if (entry.isDirectory) return Icons.Default.Folder
    val ext = entry.path.substringAfterLast('.', "").lowercase()
    return when (ext) {
        "jpg", "jpeg", "png", "heic", "webp", "gif" -> Icons.Default.Image
        "mov", "mp4", "m4v", "mkv" -> Icons.Default.Movie
        "mp3", "m4a", "opus", "wav", "flac" -> Icons.Default.AudioFile
        "pdf", "txt", "md", "doc", "docx" -> Icons.Default.Description
        else -> Icons.AutoMirrored.Filled.InsertDriveFile
    }
}

private fun entryDetailSubtitle(entry: FfiEntrySummary): String {
    if (entry.isDirectory) return "Folder"
    val orig = formatBytes(entry.originalSize)
    val stored = formatBytes(entry.storedSize)
    val saved = if (entry.originalSize > 0u && entry.storedSize < entry.originalSize) {
        val pct = ((1.0 - entry.storedSize.toDouble() / entry.originalSize.toDouble()) * 100.0).roundToInt()
        if (pct > 0) " (-$pct%)" else ""
    } else ""
    val codec = if (entry.compressed) "Compressed" else "Stored"
    return "$orig → $stored$saved • $codec"
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CreateArchiveSheet(
    onDismiss: () -> Unit,
    onConfirm: (FfiCreateConfig) -> Unit
) {
    var encrypt by remember { mutableStateOf(true) }
    var useAes by remember { mutableStateOf(false) }
    var password by remember { mutableStateOf("") }
    var recipientPk by remember { mutableStateOf("") }
    var level by remember { mutableIntStateOf(3) }

    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    ModalBottomSheet(onDismissRequest = onDismiss, sheetState = sheetState) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 24.dp, vertical = 12.dp)
                .verticalScroll(rememberScrollState()),
            verticalArrangement = Arrangement.spacedBy(14.dp)
        ) {
            Text("New Archive", style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.SemiBold)

            Surface(
                shape = RoundedCornerShape(20.dp),
                color = MaterialTheme.colorScheme.surfaceContainerLow
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp)
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Column {
                            Text("Encrypt Archive", style = MaterialTheme.typography.titleMedium)
                            Text(
                                if (encrypt) "Password or post-quantum protected" else "No encryption",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant
                            )
                        }
                        Switch(checked = encrypt, onCheckedChange = { encrypt = it })
                    }

                    if (encrypt) {
                        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.4f))
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            FilterChip(
                                selected = !useAes,
                                onClick = { useAes = false },
                                label = { Text("XChaCha20") },
                                shape = CircleShape
                            )
                            FilterChip(
                                selected = useAes,
                                onClick = { useAes = true },
                                label = { Text("AES-256-GCM") },
                                shape = CircleShape
                            )
                        }
                        OutlinedTextField(
                            value = password,
                            onValueChange = { password = it },
                            label = { Text("Password") },
                            visualTransformation = PasswordVisualTransformation(),
                            singleLine = true,
                            shape = RoundedCornerShape(16.dp),
                            modifier = Modifier.fillMaxWidth()
                        )
                        OutlinedTextField(
                            value = recipientPk,
                            onValueChange = { recipientPk = it },
                            label = { Text("Recipient Public Key (optional)") },
                            singleLine = true,
                            shape = RoundedCornerShape(16.dp),
                            modifier = Modifier.fillMaxWidth()
                        )
                    }
                }
            }

            Surface(
                shape = RoundedCornerShape(20.dp),
                color = MaterialTheme.colorScheme.surfaceContainerLow
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    Text("Compression", style = MaterialTheme.typography.titleSmall)
                    Row(
                        modifier = Modifier.horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        listOf(1 to "Fast", 3 to "Balanced", 9 to "High", 19 to "Ultra").forEach { (lv, name) ->
                            FilterChip(
                                selected = level == lv,
                                onClick = { level = lv },
                                label = { Text(name) },
                                shape = CircleShape
                            )
                        }
                    }
                }
            }

            Button(
                enabled = !encrypt || password.isNotEmpty() || recipientPk.isNotBlank(),
                shape = CircleShape,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(54.dp),
                onClick = {
                    val recs = recipientPk.trim().takeIf { it.isNotEmpty() }?.let { listOf(it) } ?: emptyList()
                    onConfirm(
                        FfiCreateConfig(
                            cipherSuite = if (!encrypt) FfiCipherSuite.NONE else if (useAes) FfiCipherSuite.AES256_GCM else FfiCipherSuite.X_CHA_CHA20_POLY1305,
                            password = if (encrypt && password.isNotEmpty()) password else null,
                            recipientPublicKeys = recs,
                            compressionLevel = level
                        )
                    )
                }
            ) {
                Text("Create Archive")
            }
            Spacer(Modifier.height(16.dp))
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun UnlockSheet(
    onDismiss: () -> Unit,
    onUnlock: (String?, String?) -> Unit
) {
    var password by remember { mutableStateOf("") }
    var secretKey by remember { mutableStateOf("") }

    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    ModalBottomSheet(onDismissRequest = onDismiss, sheetState = sheetState) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 24.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp)
        ) {
            Text("Unlock Archive", style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.SemiBold)
            OutlinedTextField(
                value = password,
                onValueChange = { password = it },
                label = { Text("Password") },
                visualTransformation = PasswordVisualTransformation(),
                singleLine = true,
                shape = RoundedCornerShape(16.dp),
                modifier = Modifier.fillMaxWidth()
            )
            OutlinedTextField(
                value = secretKey,
                onValueChange = { secretKey = it },
                label = { Text("Or Recipient Secret Key (vyp3sk1:…)") },
                singleLine = true,
                shape = RoundedCornerShape(16.dp),
                modifier = Modifier.fillMaxWidth()
            )
            Button(
                enabled = password.isNotEmpty() || secretKey.isNotBlank(),
                shape = CircleShape,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(54.dp),
                onClick = {
                    onUnlock(password.takeIf { it.isNotEmpty() }, secretKey.trim().takeIf { it.isNotEmpty() })
                }
            ) {
                Text("Unlock")
            }
            Spacer(Modifier.height(16.dp))
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ArchiveInfoSheet(
    summary: FfiArchiveSummary,
    onDismiss: () -> Unit,
    onSaveToDownloads: () -> Unit,
    onVerify: () -> Unit,
    onRecompressUltra: () -> Unit,
    onExportZip: () -> Unit,
    onRekey: () -> Unit,
    onSaveNote: (String) -> Unit
) {
    var noteDraft by remember(summary.note) { mutableStateOf(summary.note ?: "") }
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    ModalBottomSheet(onDismissRequest = onDismiss, sheetState = sheetState) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 24.dp, vertical = 12.dp)
                .verticalScroll(rememberScrollState()),
            verticalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            Text("Archive Details", style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.SemiBold)

            Surface(
                shape = RoundedCornerShape(20.dp),
                color = MaterialTheme.colorScheme.surfaceContainerLow
            ) {
                Column(
                    modifier = Modifier.padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    InfoRow("Format", "VYP v${summary.formatVersion}")
                    InfoRow(
                        "Encryption",
                        if (!summary.encrypted) "None"
                        else if (summary.cipherSuite == FfiCipherSuite.AES256_GCM) "AES-256-GCM"
                        else "XChaCha20-Poly1305"
                    )
                    if (summary.hasPasswordSlot) InfoRow("Password KDF", "Argon2id")
                    if (summary.recipientCount > 0u) InfoRow("PQ Recipients", "ML-KEM-1024 + X25519 (${summary.recipientCount})")
                    InfoRow("Items", "${summary.entryCount}")
                    InfoRow("Original Size", formatBytes(summary.totalOriginalBytes))
                    InfoRow("Stored Size", formatBytes(summary.totalStoredBytes))
                    if (summary.totalOriginalBytes > 0u) {
                        InfoRow(
                            "Space Saved",
                            "${formatBytes(summary.spaceSavedBytes)} (${String.format("%.1f", summary.spaceSavedPercent)}%)"
                        )
                        InfoRow("Ratio", String.format("%.2fx", summary.compressionRatio))
                    }
                }
            }

            Surface(
                shape = RoundedCornerShape(20.dp),
                color = MaterialTheme.colorScheme.surfaceContainerLow
            ) {
                Column(
                    modifier = Modifier.padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    Text(
                        if (summary.encrypted) "Archive Note (Encrypted)" else "Archive Note",
                        style = MaterialTheme.typography.titleSmall
                    )
                    OutlinedTextField(
                        value = noteDraft,
                        onValueChange = { noteDraft = it },
                        placeholder = { Text("Add an optional note…") },
                        minLines = 2,
                        maxLines = 4,
                        shape = RoundedCornerShape(14.dp),
                        modifier = Modifier.fillMaxWidth()
                    )
                    TextButton(
                        onClick = { onSaveNote(noteDraft) },
                        modifier = Modifier.align(Alignment.End)
                    ) {
                        Text("Save Note")
                    }
                }
            }

            FilledTonalButton(
                onClick = onVerify,
                shape = CircleShape,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(50.dp)
            ) {
                Icon(Icons.Default.VerifiedUser, contentDescription = null)
                Spacer(Modifier.width(8.dp))
                Text("Verify Integrity")
            }
            FilledTonalButton(
                onClick = onRecompressUltra,
                shape = CircleShape,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(50.dp)
            ) {
                Icon(Icons.Default.Compress, contentDescription = null)
                Spacer(Modifier.width(8.dp))
                Text("Recompress Ultra")
            }
            FilledTonalButton(
                onClick = onRekey,
                shape = CircleShape,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(50.dp)
            ) {
                Icon(Icons.Default.LockReset, contentDescription = null)
                Spacer(Modifier.width(8.dp))
                Text("Protect / Change Encryption")
            }
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp)
            ) {
                OutlinedButton(
                    onClick = onSaveToDownloads,
                    shape = CircleShape,
                    modifier = Modifier
                        .weight(1f)
                        .height(50.dp)
                ) {
                    Icon(Icons.Default.SaveAlt, contentDescription = null)
                    Spacer(Modifier.width(6.dp))
                    Text("Save .vyp")
                }
                OutlinedButton(
                    onClick = onExportZip,
                    shape = CircleShape,
                    modifier = Modifier
                        .weight(1f)
                        .height(50.dp)
                ) {
                    Icon(Icons.Default.FolderZip, contentDescription = null)
                    Spacer(Modifier.width(6.dp))
                    Text("Export .zip")
                }
            }
            Spacer(Modifier.height(16.dp))
        }
    }
}

@Composable
private fun InfoRow(label: String, value: String) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween
    ) {
        Text(label, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        Text(value, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun QrTransferSheet(
    archiveFile: File?,
    onDismiss: () -> Unit,
    onArchiveReceived: (File) -> Unit
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var tab by remember { mutableIntStateOf(if (archiveFile != null) 0 else 1) }
    var lanServer by remember { mutableStateOf<FfiLocalTransferServer?>(null) }
    var isReceiving by remember { mutableStateOf(false) }
    var rxBytes by remember { mutableLongStateOf(0L) }
    var rxTotal by remember { mutableLongStateOf(-1L) }
    var rxSpeedMbps by remember { mutableDoubleStateOf(0.0) }
    var cancelDownload by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }

    DisposableEffect(archiveFile) {
        if (archiveFile != null) {
            scope.launch {
                runCatching {
                    withContext(Dispatchers.IO) { FfiLocalTransferServer.start(archiveFile.absolutePath) }
                }.onSuccess { lanServer = it }.onFailure { error = it.message }
            }
        }
        onDispose {
            lanServer?.stop()
        }
    }

    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    ModalBottomSheet(
        sheetState = sheetState,
        onDismissRequest = {
            lanServer?.stop()
            onDismiss()
        }
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 24.dp, vertical = 12.dp)
                .verticalScroll(rememberScrollState()),
            verticalArrangement = Arrangement.spacedBy(12.dp),
            horizontalAlignment = Alignment.CenterHorizontally
        ) {
            Text(
                if (archiveFile != null) "QR Transfer" else "Scan QR",
                style = MaterialTheme.typography.headlineSmall,
                fontWeight = FontWeight.SemiBold
            )

            if (archiveFile != null) {
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    FilterChip(selected = tab == 0, onClick = { tab = 0 }, label = { Text("Share QR") }, shape = CircleShape)
                    FilterChip(selected = tab == 1, onClick = { tab = 1 }, label = { Text("Scan QR") }, shape = CircleShape)
                }
            }

            if (tab == 0 && archiveFile != null) {
                val srv = lanServer
                if (srv != null) {
                    QrMatrixCanvas(
                        width = srv.qrWidth().toInt(),
                        modules = srv.qrModules(),
                        modifier = Modifier
                            .size(240.dp)
                            .background(Color.White, RoundedCornerShape(16.dp))
                            .padding(14.dp)
                    )
                    Text(
                        "Scan on the same Wi-Fi to download the full archive.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant
                    )
                } else if (error != null) {
                    Text(error!!, color = MaterialTheme.colorScheme.error)
                } else {
                    CircularProgressIndicator()
                }
            } else {
                AnimatedContent(
                    targetState = isReceiving,
                    transitionSpec = { fadeIn() togetherWith fadeOut() },
                    label = "qrToRx"
                ) { receiving ->
                    if (receiving) {
                        Surface(
                            shape = RoundedCornerShape(24.dp),
                            color = MaterialTheme.colorScheme.secondaryContainer,
                            modifier = Modifier.fillMaxWidth()
                        ) {
                            Column(
                                modifier = Modifier.padding(20.dp),
                                verticalArrangement = Arrangement.spacedBy(12.dp)
                            ) {
                                val pct = if (rxTotal > 0L) ((rxBytes * 100L) / rxTotal).toInt() else -1
                                Text(
                                    text = if (pct >= 0) "Receiving Archive • $pct%" else "Connecting…",
                                    style = MaterialTheme.typography.titleMedium,
                                    fontWeight = FontWeight.SemiBold
                                )
                                if (rxTotal > 0L) {
                                    LinearProgressIndicator(
                                        progress = { (rxBytes.toFloat() / rxTotal.toFloat()).coerceIn(0f, 1f) },
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .clip(CircleShape)
                                    )
                                    Text(
                                        text = "${formatBytes(rxBytes.toULong())} / ${formatBytes(rxTotal.toULong())} • ${String.format("%.1f", rxSpeedMbps)} MB/s",
                                        style = MaterialTheme.typography.bodySmall,
                                        color = MaterialTheme.colorScheme.onSecondaryContainer
                                    )
                                } else {
                                    LinearProgressIndicator(
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .clip(CircleShape)
                                    )
                                    Text(
                                        text = "${formatBytes(rxBytes.toULong())} • ${String.format("%.1f", rxSpeedMbps)} MB/s",
                                        style = MaterialTheme.typography.bodySmall
                                    )
                                }
                                TextButton(onClick = { cancelDownload = true }) {
                                    Text("Cancel")
                                }
                            }
                        }
                    } else {
                        QrCameraScannerView { scanned ->
                            error = null
                            isReceiving = true
                            cancelDownload = false
                            rxBytes = 0L
                            rxTotal = -1L
                            rxSpeedMbps = 0.0
                            scope.launch {
                                runCatching {
                                    withContext(Dispatchers.IO) {
                                        val out = File(context.cacheDir, "qr_received_${System.currentTimeMillis()}.vyp")
                                        if (scanned.startsWith("http://") || scanned.startsWith("https://")) {
                                            val targetUrl = if (scanned.endsWith("/")) "${scanned}raw" else scanned
                                            val conn = (java.net.URL(targetUrl).openConnection() as java.net.HttpURLConnection).apply {
                                                connectTimeout = 10_000
                                                readTimeout = 30_000
                                                useCaches = false
                                            }
                                            val total = conn.contentLengthLong
                                            withContext(Dispatchers.Main) { rxTotal = total }
                                            val buf = ByteArray(512 * 1024)
                                            var downloaded = 0L
                                            val startNs = System.nanoTime()
                                            var lastUiNs = startNs
                                            conn.inputStream.buffered(512 * 1024).use { inp ->
                                                out.outputStream().buffered(512 * 1024).use { o ->
                                                    while (true) {
                                                        if (cancelDownload) {
                                                            throw java.util.concurrent.CancellationException("Cancelled")
                                                        }
                                                        val n = inp.read(buf)
                                                        if (n <= 0) break
                                                        o.write(buf, 0, n)
                                                        downloaded += n
                                                        val now = System.nanoTime()
                                                        if (now - lastUiNs >= 120_000_000L) {
                                                            val elapsedSec = ((now - startNs).coerceAtLeast(1L)) / 1_000_000_000.0
                                                            val speed = (downloaded / (1024.0 * 1024.0)) / elapsedSec
                                                            val snapBytes = downloaded
                                                            withContext(Dispatchers.Main) {
                                                                rxBytes = snapBytes
                                                                rxSpeedMbps = speed
                                                            }
                                                            lastUiNs = now
                                                        }
                                                    }
                                                    o.flush()
                                                }
                                            }
                                            conn.disconnect()
                                        } else {
                                            val rx = QrReceiver()
                                            rx.ingest(scanned)
                                            rx.assembleToFile(out.absolutePath)
                                        }
                                        out
                                    }
                                }.onSuccess { out ->
                                    isReceiving = false
                                    lanServer?.stop()
                                    onArchiveReceived(out)
                                }.onFailure { err ->
                                    isReceiving = false
                                    if (err !is java.util.concurrent.CancellationException) {
                                        error = err.message ?: "Could not receive QR"
                                    }
                                }
                            }
                        }
                    }
                }
                error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            }
            Spacer(Modifier.height(16.dp))
        }
    }
}

@Composable
fun QrMatrixCanvas(width: Int, modules: ByteArray, modifier: Modifier = Modifier) {
    Canvas(modifier = modifier) {
        if (width <= 0) return@Canvas
        val cell = minOf(size.width, size.height) / width
        for (r in 0 until width) {
            for (c in 0 until width) {
                val i = r * width + c
                if (i < modules.size && modules[i].toInt() == 1) {
                    drawRect(
                        color = Color.Black,
                        topLeft = Offset(c * cell, r * cell),
                        size = Size(ceil(cell), ceil(cell))
                    )
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun KeypairSheet(onDismiss: () -> Unit) {
    val clipboard = LocalClipboardManager.current
    var kp by remember { mutableStateOf<FfiHybridKeypair?>(null) }

    LaunchedEffect(Unit) {
        kp = withContext(Dispatchers.IO) { generateRecipientKeypair() }
    }

    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    ModalBottomSheet(onDismissRequest = onDismiss, sheetState = sheetState) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 24.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            Text("Post-Quantum Keys", style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.SemiBold)
            Text("X25519 + NIST FIPS 203 ML-KEM-1024", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            kp?.let {
                Text("Key ID: ${it.keyIdHex}", style = MaterialTheme.typography.labelMedium)
                Surface(shape = RoundedCornerShape(16.dp), color = MaterialTheme.colorScheme.surfaceContainerLow) {
                    Text(
                        it.publicKey,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                        fontFamily = FontFamily.Monospace,
                        modifier = Modifier.padding(12.dp)
                    )
                }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    FilledTonalButton(onClick = { clipboard.setText(AnnotatedString(it.publicKey)) }, shape = CircleShape) {
                        Text("Copy Public")
                    }
                    FilledTonalButton(onClick = { clipboard.setText(AnnotatedString(it.secretKey)) }, shape = CircleShape) {
                        Text("Copy Secret")
                    }
                }
            } ?: CircularProgressIndicator()
            Spacer(Modifier.height(16.dp))
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun RichPreviewSheet(entry: FfiEntrySummary, file: File, onDismiss: () -> Unit) {
    val context = LocalContext.current
    val ext = entry.path.substringAfterLast('.', "").lowercase()
    val isVideo = ext in setOf("mov", "mp4", "m4v", "mkv", "webm")
    val isImage = ext in setOf("jpg", "jpeg", "png", "webp", "gif", "heic")
    val isText = ext in setOf("txt", "md", "json", "csv", "xml", "log", "rs", "kt", "swift")

    val bitmap = remember(file) {
        if (isImage) BitmapFactory.decodeFile(file.absolutePath) else null
    }
    val textContent = remember(file) {
        if (isText && file.length() <= 512 * 1024) {
            runCatching { file.readText() }.getOrNull()
        } else null
    }

    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    ModalBottomSheet(onDismissRequest = onDismiss, sheetState = sheetState) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 24.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp)
        ) {
            Text(
                text = entry.path.substringAfterLast('/'),
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )

            if (bitmap != null) {
                Image(
                    bitmap = bitmap.asImageBitmap(),
                    contentDescription = entry.path,
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(max = 360.dp)
                        .clip(RoundedCornerShape(20.dp))
                )
            } else if (isVideo) {
                AndroidView(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(260.dp)
                        .clip(RoundedCornerShape(20.dp)),
                    factory = { ctx ->
                        VideoView(ctx).apply {
                            val mc = MediaController(ctx)
                            mc.setAnchorView(this)
                            setMediaController(mc)
                            setVideoURI(Uri.fromFile(file))
                            setOnPreparedListener { mp ->
                                mp.isLooping = false
                                start()
                            }
                        }
                    }
                )
            } else if (textContent != null) {
                Surface(
                    shape = RoundedCornerShape(18.dp),
                    color = MaterialTheme.colorScheme.surfaceContainerLow,
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(max = 340.dp)
                ) {
                    Text(
                        text = textContent,
                        fontFamily = FontFamily.Monospace,
                        style = MaterialTheme.typography.bodySmall,
                        modifier = Modifier
                            .padding(14.dp)
                            .verticalScroll(rememberScrollState())
                    )
                }
            } else {
                Surface(
                    shape = RoundedCornerShape(20.dp),
                    color = MaterialTheme.colorScheme.surfaceContainerLow,
                    modifier = Modifier.fillMaxWidth()
                ) {
                    Column(
                        modifier = Modifier.padding(18.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp)
                    ) {
                        Text(entry.path, style = MaterialTheme.typography.bodyMedium)
                        Text(
                            "${formatBytes(entry.originalSize)} • ${if (ext.isEmpty()) "File" else ext.uppercase()}",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant
                        )
                    }
                }
            }

            Row(horizontalArrangement = Arrangement.spacedBy(10.dp), modifier = Modifier.fillMaxWidth()) {
                FilledTonalButton(
                    onClick = {
                        val mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "*/*"
                        val uri = FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", file)
                        val intent = Intent(Intent.ACTION_SEND).apply {
                            type = mime
                            putExtra(Intent.EXTRA_STREAM, uri)
                            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                        }
                        runCatching { context.startActivity(Intent.createChooser(intent, "Share file")) }
                    },
                    shape = CircleShape,
                    modifier = Modifier.weight(1f).height(50.dp)
                ) {
                    Icon(Icons.Default.Share, contentDescription = null)
                    Spacer(Modifier.width(6.dp))
                    Text("Share")
                }
                FilledTonalButton(
                    onClick = {
                        saveToPhoneDownloads(context, file, entry.path.substringAfterLast('/'))
                    },
                    shape = CircleShape,
                    modifier = Modifier.weight(1f).height(50.dp)
                ) {
                    Icon(Icons.Default.SaveAlt, contentDescription = null)
                    Spacer(Modifier.width(6.dp))
                    Text("Save")
                }
            }
            OutlinedButton(
                onClick = {
                    val mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "*/*"
                    val uri = FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", file)
                    val intent = Intent(Intent.ACTION_VIEW).apply {
                        setDataAndType(uri, mime)
                        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    }
                    runCatching { context.startActivity(Intent.createChooser(intent, "Open with")) }
                },
                shape = CircleShape,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(48.dp)
            ) {
                Icon(Icons.AutoMirrored.Filled.OpenInNew, contentDescription = null)
                Spacer(Modifier.width(8.dp))
                Text("Open with System App")
            }
            Spacer(Modifier.height(16.dp))
        }
    }
}

@Composable
private fun UnusedPlaceholder(onDismiss: () -> Unit) {
    if (false) {
        AlertDialog(
            onDismissRequest = onDismiss,
            title = { Text("") },
            text = { Box {} },
            confirmButton = { TextButton(onClick = onDismiss) { Text("Close") } }
        )
    }
}

private fun copyUriToCacheFast(
    context: Context,
    uri: Uri,
    fallbackName: String,
    isCancelled: () -> Boolean,
    onProgress: (Long, Long) -> Unit
): File? {
    val dst = File(context.cacheDir, fallbackName)
    return runCatching {
        val total = context.contentResolver.query(uri, arrayOf(OpenableColumns.SIZE), null, null, null)?.use { c ->
            if (c.moveToFirst() && !c.isNull(0)) c.getLong(0) else -1L
        } ?: -1L
        val buf = ByteArray(512 * 1024)
        var copied = 0L
        var lastUiNs = System.nanoTime()
        context.contentResolver.openInputStream(uri)?.buffered(512 * 1024)?.use { inp ->
            dst.outputStream().buffered(512 * 1024).use { out ->
                while (true) {
                    if (isCancelled()) {
                        throw java.util.concurrent.CancellationException("Cancelled")
                    }
                    val n = inp.read(buf)
                    if (n <= 0) break
                    out.write(buf, 0, n)
                    copied += n
                    val now = System.nanoTime()
                    if (now - lastUiNs >= 120_000_000L) {
                        onProgress(copied, total)
                        lastUiNs = now
                    }
                }
                out.flush()
            }
        } ?: return null
        dst
    }.onFailure {
        dst.delete()
    }.getOrNull()
}

private fun copyUriToCache(context: Context, uri: Uri, fallbackName: String): File? {
    return copyUriToCacheFast(context, uri, fallbackName, { false }, { _, _ -> })
}

private fun queryDisplayName(context: Context, uri: Uri): String? {
    return context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
        if (c.moveToFirst()) c.getString(0) else null
    }
}

private fun copyDirectoryToDocumentTree(context: Context, dir: File, targetDoc: DocumentFile) {
    dir.listFiles()?.forEach { child ->
        if (child.isDirectory) {
            val sub = targetDoc.findFile(child.name) ?: targetDoc.createDirectory(child.name)
            if (sub != null) copyDirectoryToDocumentTree(context, child, sub)
        } else {
            val doc = targetDoc.createFile("application/octet-stream", child.name) ?: return@forEach
            context.contentResolver.openOutputStream(doc.uri)?.use { out ->
                child.inputStream().use { inp -> inp.copyTo(out) }
            }
        }
    }
}

private fun shareFile(context: Context, file: File, name: String) {
    val shared = File(context.cacheDir, name)
    if (file.absolutePath != shared.absolutePath) {
        file.copyTo(shared, overwrite = true)
    }
    val uri = FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", shared)
    val intent = Intent(Intent.ACTION_SEND).apply {
        type = "application/octet-stream"
        putExtra(Intent.EXTRA_STREAM, uri)
        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    }
    context.startActivity(Intent.createChooser(intent, "Share VYP Archive"))
}

@Composable
fun TransferTabScreen(onArchiveReceived: (File) -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var statusText by remember { mutableStateOf<String?>(null) }
    var error by remember { mutableStateOf<String?>(null) }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(20.dp)
            .verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.spacedBy(16.dp)
    ) {
        Text("Receive via QR", style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.SemiBold)
        Text(
            "Point your camera at a VYP Wi-Fi 1-QR or Offline QR code.",
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant
        )
        QrCameraScannerView { scanned ->
            error = null
            statusText = "Receiving archive…"
            scope.launch {
                runCatching {
                    withContext(Dispatchers.IO) {
                        val out = File(context.cacheDir, "qr_received_${System.currentTimeMillis()}.vyp")
                        if (scanned.startsWith("http://") || scanned.startsWith("https://")) {
                            java.net.URL(scanned).openStream().use { inp ->
                                out.outputStream().use { o -> inp.copyTo(o) }
                            }
                        } else {
                            val rx = QrReceiver()
                            rx.ingest(scanned)
                            rx.assembleToFile(out.absolutePath)
                        }
                        out
                    }
                }.onSuccess { onArchiveReceived(it) }.onFailure {
                    statusText = null
                    error = it.message ?: "Transfer failed"
                }
            }
        }
        statusText?.let { Text(it, style = MaterialTheme.typography.bodyMedium) }
        error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
    }
}

@Composable
fun SettingsTabScreen(
    themeMode: String,
    onThemeModeChange: (String) -> Unit,
    dynamicColor: Boolean,
    onDynamicColorChange: (Boolean) -> Unit,
    defaultCompression: Int,
    onCompressionChange: (Int) -> Unit,
    defaultOverwrite: String,
    onOverwriteChange: (String) -> Unit,
    cacheSizeBytes: ULong,
    onOpenKeypair: () -> Unit,
    onImportZip: () -> Unit,
    onCheckUpdates: () -> Unit,
    onShowOnboarding: () -> Unit,
    onClearCache: () -> Unit
) {
    val context = LocalContext.current
    var cacheBytes by remember(cacheSizeBytes) { mutableStateOf(cacheSizeBytes) }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(horizontal = 16.dp, vertical = 12.dp)
            .verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.spacedBy(14.dp)
    ) {
        Text(
            "Appearance",
            style = MaterialTheme.typography.labelLarge,
            color = MaterialTheme.colorScheme.primary,
            modifier = Modifier.padding(horizontal = 8.dp)
        )
        Surface(shape = RoundedCornerShape(24.dp), color = MaterialTheme.colorScheme.surfaceContainerLow) {
            Column(modifier = Modifier.padding(18.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Text("Theme", style = MaterialTheme.typography.titleMedium)
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    listOf("system" to "System", "light" to "Light", "dark" to "Dark").forEach { (key, label) ->
                        FilterChip(
                            selected = themeMode == key,
                            onClick = { onThemeModeChange(key) },
                            label = { Text(label) },
                            shape = CircleShape
                        )
                    }
                }
                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text("Material You", style = MaterialTheme.typography.titleMedium)
                        Text(
                            "Adapt colors from your wallpaper",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant
                        )
                    }
                    Switch(checked = dynamicColor, onCheckedChange = onDynamicColorChange)
                }
            }
        }

        Text(
            "Archive Defaults",
            style = MaterialTheme.typography.labelLarge,
            color = MaterialTheme.colorScheme.primary,
            modifier = Modifier.padding(horizontal = 8.dp)
        )
        Surface(shape = RoundedCornerShape(24.dp), color = MaterialTheme.colorScheme.surfaceContainerLow) {
            Column(modifier = Modifier.padding(18.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Text("Default Compression", style = MaterialTheme.typography.titleMedium)
                Row(
                    modifier = Modifier.horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    listOf(1 to "Fast", 3 to "Balanced", 9 to "High", 19 to "Ultra").forEach { (lv, name) ->
                        FilterChip(
                            selected = defaultCompression == lv,
                            onClick = { onCompressionChange(lv) },
                            label = { Text(name) },
                            shape = CircleShape
                        )
                    }
                }
                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f))
                Text("Extract Existing Files", style = MaterialTheme.typography.titleMedium)
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    listOf("overwrite" to "Overwrite", "skip" to "Skip", "fail" to "Protect").forEach { (key, label) ->
                        FilterChip(
                            selected = defaultOverwrite == key,
                            onClick = { onOverwriteChange(key) },
                            label = { Text(label) },
                            shape = CircleShape
                        )
                    }
                }
            }
        }

        Text(
            "Tools & Storage",
            style = MaterialTheme.typography.labelLarge,
            color = MaterialTheme.colorScheme.primary,
            modifier = Modifier.padding(horizontal = 8.dp)
        )
        Surface(shape = RoundedCornerShape(24.dp), color = MaterialTheme.colorScheme.surfaceContainerLow) {
            Column {
                ListItem(
                    modifier = Modifier.clickable { onOpenKeypair() },
                    colors = ListItemDefaults.colors(containerColor = Color.Transparent),
                    leadingContent = { Icon(Icons.Default.Key, contentDescription = null) },
                    headlineContent = { Text("Post-Quantum Keys") },
                    supportingContent = { Text("Generate ML-KEM-1024 + X25519 keypair") },
                    trailingContent = { Icon(Icons.Default.ChevronRight, contentDescription = null) }
                )
                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f))
                ListItem(
                    modifier = Modifier.clickable { onImportZip() },
                    colors = ListItemDefaults.colors(containerColor = Color.Transparent),
                    leadingContent = { Icon(Icons.Default.FolderZip, contentDescription = null) },
                    headlineContent = { Text("Convert .zip to .vyp") },
                    supportingContent = { Text("Import a standard ZIP archive") },
                    trailingContent = { Icon(Icons.Default.ChevronRight, contentDescription = null) }
                )
                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f))
                ListItem(
                    modifier = Modifier.clickable {
                        onClearCache()
                        cacheBytes = 0u
                    },
                    colors = ListItemDefaults.colors(containerColor = Color.Transparent),
                    leadingContent = { Icon(Icons.Default.CleaningServices, contentDescription = null) },
                    headlineContent = { Text("Clear App Cache") },
                    supportingContent = { Text("${formatBytes(cacheBytes)} in temporary app storage") },
                    trailingContent = { Icon(Icons.Default.DeleteSweep, contentDescription = null) }
                )
            }
        }

        Text(
            "About",
            style = MaterialTheme.typography.labelLarge,
            color = MaterialTheme.colorScheme.primary,
            modifier = Modifier.padding(horizontal = 8.dp)
        )
        Surface(shape = RoundedCornerShape(24.dp), color = MaterialTheme.colorScheme.surfaceContainerLow) {
            Column {
                ListItem(
                    modifier = Modifier.clickable {
                        val intent = Intent(Intent.ACTION_VIEW, Uri.parse("https://github.com/bharadwajsanket/vyp-archiver"))
                        runCatching { context.startActivity(intent) }
                    },
                    colors = ListItemDefaults.colors(containerColor = Color.Transparent),
                    leadingContent = { Icon(Icons.Default.Code, contentDescription = null) },
                    headlineContent = { Text("Source Code on GitHub") },
                    supportingContent = { Text("github.com/bharadwajsanket/vyp-archiver") },
                    trailingContent = { Icon(Icons.AutoMirrored.Filled.OpenInNew, contentDescription = null) }
                )
                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f))
                ListItem(
                    modifier = Modifier.clickable { onCheckUpdates() },
                    colors = ListItemDefaults.colors(containerColor = Color.Transparent),
                    leadingContent = { Icon(Icons.Default.SystemUpdate, contentDescription = null) },
                    headlineContent = { Text("Check for Updates") },
                    supportingContent = { Text("GitHub Releases OTA (current: v3.5.4)") },
                    trailingContent = { Icon(Icons.Default.ChevronRight, contentDescription = null) }
                )
                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f))
                ListItem(
                    modifier = Modifier.clickable { onShowOnboarding() },
                    colors = ListItemDefaults.colors(containerColor = Color.Transparent),
                    leadingContent = { Icon(Icons.Default.WavingHand, contentDescription = null) },
                    headlineContent = { Text("Welcome Guide") },
                    supportingContent = { Text("Review VYP intro & permissions") },
                    trailingContent = { Icon(Icons.Default.ChevronRight, contentDescription = null) }
                )
                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f))
                ListItem(
                    colors = ListItemDefaults.colors(containerColor = Color.Transparent),
                    leadingContent = { Icon(Icons.Default.Verified, contentDescription = null) },
                    headlineContent = { Text("VYP 3.5.4") },
                    supportingContent = { Text("Zstandard • XChaCha20-Poly1305 • Argon2id • ML-KEM-1024") }
                )
            }
        }
        Spacer(Modifier.height(16.dp))
    }
}

private fun computeCacheSize(context: Context): ULong {
    fun dirSize(f: File): Long {
        if (!f.exists()) return 0L
        if (f.isFile) return f.length()
        return f.listFiles()?.sumOf { dirSize(it) } ?: 0L
    }
    return dirSize(context.cacheDir).toULong()
}

private fun saveToPhoneDownloads(context: Context, file: File, fileName: String): Boolean {
    return runCatching {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val values = ContentValues().apply {
                put(MediaStore.Downloads.DISPLAY_NAME, fileName)
                put(MediaStore.Downloads.MIME_TYPE, "application/octet-stream")
                put(MediaStore.Downloads.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS)
            }
            val uri = context.contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
                ?: return false
            context.contentResolver.openOutputStream(uri)?.use { out ->
                file.inputStream().buffered(512 * 1024).use { inp ->
                    inp.copyTo(out, 512 * 1024)
                }
            } ?: return false
            true
        } else {
            val dir = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
            dir.mkdirs()
            val dst = File(dir, fileName)
            file.copyTo(dst, overwrite = true)
            true
        }
    }.getOrDefault(false)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun RekeyArchiveSheet(
    onDismiss: () -> Unit,
    onConfirm: (FfiCreateConfig) -> Unit
) {
    var encrypt by remember { mutableStateOf(true) }
    var useAes by remember { mutableStateOf(false) }
    var password by remember { mutableStateOf("") }
    var recipientPk by remember { mutableStateOf("") }
    var level by remember { mutableIntStateOf(3) }

    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    ModalBottomSheet(onDismissRequest = onDismiss, sheetState = sheetState) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 24.dp, vertical = 12.dp)
                .verticalScroll(rememberScrollState()),
            verticalArrangement = Arrangement.spacedBy(14.dp)
        ) {
            Text("Protect / Change Encryption", style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.SemiBold)
            Surface(shape = RoundedCornerShape(20.dp), color = MaterialTheme.colorScheme.surfaceContainerLow) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Text("Encrypt Archive", style = MaterialTheme.typography.titleMedium)
                    Switch(checked = encrypt, onCheckedChange = { encrypt = it })
                }
            }
            if (encrypt) {
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    FilterChip(selected = !useAes, onClick = { useAes = false }, label = { Text("XChaCha20") }, shape = CircleShape)
                    FilterChip(selected = useAes, onClick = { useAes = true }, label = { Text("AES-256-GCM") }, shape = CircleShape)
                }
                OutlinedTextField(
                    value = password,
                    onValueChange = { password = it },
                    label = { Text("New Password") },
                    visualTransformation = PasswordVisualTransformation(),
                    singleLine = true,
                    shape = RoundedCornerShape(16.dp),
                    modifier = Modifier.fillMaxWidth()
                )
                OutlinedTextField(
                    value = recipientPk,
                    onValueChange = { recipientPk = it },
                    label = { Text("Recipient Public Key (optional)") },
                    singleLine = true,
                    shape = RoundedCornerShape(16.dp),
                    modifier = Modifier.fillMaxWidth()
                )
            }
            Text("Compression", style = MaterialTheme.typography.labelLarge)
            Row(modifier = Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                listOf(1 to "Fast", 3 to "Balanced", 9 to "High", 19 to "Ultra").forEach { (lv, name) ->
                    FilterChip(selected = level == lv, onClick = { level = lv }, label = { Text(name) }, shape = CircleShape)
                }
            }
            Button(
                enabled = !encrypt || password.isNotEmpty() || recipientPk.isNotBlank(),
                shape = CircleShape,
                modifier = Modifier.fillMaxWidth().height(54.dp),
                onClick = {
                    val recs = recipientPk.trim().takeIf { it.isNotEmpty() }?.let { listOf(it) } ?: emptyList()
                    onConfirm(
                        FfiCreateConfig(
                            cipherSuite = if (!encrypt) FfiCipherSuite.NONE else if (useAes) FfiCipherSuite.AES256_GCM else FfiCipherSuite.X_CHA_CHA20_POLY1305,
                            password = if (encrypt && password.isNotEmpty()) password else null,
                            recipientPublicKeys = recs,
                            compressionLevel = level
                        )
                    )
                }
            ) { Text("Apply") }
            Spacer(Modifier.height(16.dp))
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun UpdateSheet(onDismiss: () -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var status by remember { mutableStateOf("Checking GitHub Releases…") }
    var notes by remember { mutableStateOf("") }
    var apkUrl by remember { mutableStateOf<String?>(null) }
    var isDownloading by remember { mutableStateOf(false) }

    LaunchedEffect(Unit) {
        runCatching {
            withContext(Dispatchers.IO) {
                val conn = (java.net.URL("https://api.github.com/repos/bharadwajsanket/vyp-archiver/releases/latest").openConnection() as java.net.HttpURLConnection).apply {
                    setRequestProperty("User-Agent", "VYP-Android/3.5.4")
                    connectTimeout = 8000
                    readTimeout = 8000
                }
                if (conn.responseCode == 404) return@withContext Triple("No GitHub releases published yet (current: v3.5.4).", "", null as String?)
                val text = conn.inputStream.bufferedReader().readText()
                val json = org.json.JSONObject(text)
                val tag = json.optString("tag_name", "")
                val body = json.optString("body", "")
                val assets = json.optJSONArray("assets")
                var foundApk: String? = null
                if (assets != null) {
                    for (i in 0 until assets.length()) {
                        val a = assets.getJSONObject(i)
                        if (a.optString("name").endsWith(".apk")) {
                            foundApk = a.optString("browser_download_url")
                            break
                        }
                    }
                }
                val msg = if (tag.removePrefix("v").removePrefix("V") == "3.5.4") "You are up to date (v3.5.4)." else "Update available: $tag"
                Triple(msg, body, foundApk)
            }
        }.onSuccess { (m, n, u) ->
            status = m; notes = n; apkUrl = u
        }.onFailure {
            status = "Update check failed: ${it.message}"
        }
    }

    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    ModalBottomSheet(onDismissRequest = onDismiss, sheetState = sheetState) {
        Column(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            Text("Software Update", style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.SemiBold)
            Text(status, style = MaterialTheme.typography.bodyMedium)
            if (notes.isNotBlank()) {
                Text(notes, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            if (isDownloading) {
                LinearProgressIndicator(modifier = Modifier.fillMaxWidth().clip(CircleShape))
            }
            apkUrl?.let { dl ->
                Button(
                    enabled = !isDownloading,
                    shape = CircleShape,
                    modifier = Modifier.fillMaxWidth().height(52.dp),
                    onClick = {
                        isDownloading = true
                        status = "Downloading update…"
                        scope.launch {
                            runCatching {
                                withContext(Dispatchers.IO) {
                                    val out = File(context.cacheDir, "vyp-update.apk")
                                    java.net.URL(dl).openStream().buffered(256 * 1024).use { inp ->
                                        out.outputStream().buffered(256 * 1024).use { o -> inp.copyTo(o, 256 * 1024) }
                                    }
                                    out
                                }
                            }.onSuccess { apk ->
                                isDownloading = false
                                val uri = FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", apk)
                                val intent = Intent(Intent.ACTION_VIEW).apply {
                                    setDataAndType(uri, "application/vnd.android.package-archive")
                                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
                                }
                                runCatching { context.startActivity(intent) }
                            }.onFailure {
                                isDownloading = false
                                status = "Download failed: ${it.message}"
                            }
                        }
                    }
                ) { Text("Download & Install") }
            }
            Spacer(Modifier.height(16.dp))
        }
    }
}

private fun formatBytes(bytes: ULong): String {
    val b = bytes.toDouble()
    return when {
        b < 1024 -> "$bytes B"
        b < 1024 * 1024 -> String.format("%.1f KB", b / 1024)
        b < 1024 * 1024 * 1024 -> String.format("%.1f MB", b / (1024 * 1024))
        else -> String.format("%.2f GB", b / (1024 * 1024 * 1024))
    }
}

@Composable
fun OnboardingDialog(
    starAlreadyDismissed: Boolean,
    onComplete: (dismissStar: Boolean) -> Unit
) {
    val context = LocalContext.current
    val totalSteps = if (starAlreadyDismissed) 2 else 3
    var step by remember { mutableIntStateOf(0) }
    var cameraGranted by remember {
        mutableStateOf(
            androidx.core.content.ContextCompat.checkSelfPermission(
                context,
                android.Manifest.permission.CAMERA
            ) == android.content.pm.PackageManager.PERMISSION_GRANTED
        )
    }
    var cameraDeniedOnce by remember { mutableStateOf(false) }
    val cameraPermLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { granted ->
        cameraGranted = granted
        if (!granted) cameraDeniedOnce = true
    }

    val reduceMotion = remember {
        runCatching {
            android.provider.Settings.Global.getFloat(
                context.contentResolver,
                android.provider.Settings.Global.ANIMATOR_DURATION_SCALE,
                1f
            ) == 0f
        }.getOrDefault(false)
    }

    androidx.compose.ui.window.Dialog(
        onDismissRequest = { onComplete(false) },
        properties = androidx.compose.ui.window.DialogProperties(usePlatformDefaultWidth = false)
    ) {
        Surface(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 20.dp),
            shape = RoundedCornerShape(28.dp),
            color = MaterialTheme.colorScheme.surfaceContainerHigh,
            tonalElevation = 6.dp
        ) {
            Column(
                modifier = Modifier
                    .padding(24.dp)
                    .verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(16.dp)
            ) {
                AnimatedContent(
                    targetState = step,
                    transitionSpec = {
                        if (reduceMotion) {
                            androidx.compose.animation.EnterTransition.None togetherWith androidx.compose.animation.ExitTransition.None
                        } else {
                            fadeIn() togetherWith fadeOut()
                        }
                    },
                    label = "onboarding_step"
                ) { currentStep ->
                    when (currentStep) {
                        0 -> Column(
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.spacedBy(12.dp)
                        ) {
                            Surface(
                                shape = RoundedCornerShape(20.dp),
                                color = Color(0xFF16191D),
                                modifier = Modifier.size(72.dp)
                            ) {
                                Image(
                                    painter = painterResource(id = R.mipmap.ic_launcher_foreground),
                                    contentDescription = "VYP Icon",
                                    modifier = Modifier.fillMaxSize()
                                )
                            }
                            Text(
                                "Welcome to VYP",
                                style = MaterialTheme.typography.headlineSmall
                            )
                            Text(
                                "A private place to pack, protect, store and share your files.",
                                style = MaterialTheme.typography.bodyMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant
                            )
                            Spacer(Modifier.height(4.dp))
                            OnboardingInfoRow(
                                icon = Icons.Default.FolderZip,
                                title = "How it works",
                                detail = "Select files, create a VYP archive, optionally protect it with a password, and open or share it whenever needed."
                            )
                            OnboardingInfoRow(
                                icon = Icons.Default.Lock,
                                title = "Private by design",
                                detail = "Your files stay on your device. VYP does not require an account or cloud upload."
                            )
                            OnboardingInfoRow(
                                icon = Icons.Default.QrCode2,
                                title = "Effortless sharing",
                                detail = "Share archives between devices using QR codes and local connections."
                            )
                        }

                        1 -> Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                            Text(
                                "Permissions & Privacy",
                                style = MaterialTheme.typography.headlineSmall
                            )
                            Text(
                                "VYP works without broad permissions. Optional access is only used when you choose those features.",
                                style = MaterialTheme.typography.bodyMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant
                            )
                            OnboardingInfoRow(
                                icon = Icons.Default.FolderOpen,
                                title = "Files & Folders (No permission needed)",
                                detail = "VYP uses Android's system file picker so you only grant access to files you explicitly select."
                            )
                            OnboardingInfoRow(
                                icon = Icons.Default.Wifi,
                                title = "Local Network (When sharing)",
                                detail = "Used only when you start or receive a local QR transfer on your Wi-Fi network."
                            )
                            Surface(
                                shape = RoundedCornerShape(18.dp),
                                color = MaterialTheme.colorScheme.surfaceContainerLow
                            ) {
                                Column(
                                    modifier = Modifier.padding(14.dp),
                                    verticalArrangement = Arrangement.spacedBy(8.dp)
                                ) {
                                    OnboardingInfoRow(
                                        icon = Icons.Default.PhotoCamera,
                                        title = "Camera (Optional — for QR scanning)",
                                        detail = if (cameraGranted) {
                                            "Allowed. You can scan VYP QR codes right away."
                                        } else if (cameraDeniedOnce) {
                                            "Declined. You can still create, open, and share archives. Enable Camera anytime in Android App Settings."
                                        } else {
                                            "Only needed if you scan QR codes to receive archives. You can skip this and enable it later."
                                        }
                                    )
                                    if (!cameraGranted) {
                                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                            FilledTonalButton(
                                                onClick = { cameraPermLauncher.launch(android.Manifest.permission.CAMERA) }
                                            ) {
                                                Text("Allow Camera")
                                            }
                                            if (cameraDeniedOnce) {
                                                TextButton(onClick = {
                                                    val i = Intent(
                                                        android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                                                        Uri.fromParts("package", context.packageName, null)
                                                    )
                                                    runCatching { context.startActivity(i) }
                                                }) {
                                                    Text("Open Settings")
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        else -> Column(
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.spacedBy(14.dp)
                        ) {
                            Icon(
                                Icons.Default.Star,
                                contentDescription = null,
                                tint = MaterialTheme.colorScheme.primary,
                                modifier = Modifier.size(48.dp)
                            )
                            Text(
                                "Support VYP",
                                style = MaterialTheme.typography.headlineSmall
                            )
                            Text(
                                "If you find VYP useful, consider giving the project a star on GitHub. It really helps the project grow.",
                                style = MaterialTheme.typography.bodyMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant
                            )
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.End)
                            ) {
                                OutlinedButton(onClick = { onComplete(true) }) {
                                    Text("Maybe Later")
                                }
                                Button(onClick = {
                                    val intent = Intent(
                                        Intent.ACTION_VIEW,
                                        Uri.parse("https://github.com/bharadwajsanket/vyp-archiver")
                                    )
                                    runCatching { context.startActivity(intent) }
                                    onComplete(true)
                                }) {
                                    Icon(Icons.Default.Star, contentDescription = null, modifier = Modifier.size(18.dp))
                                    Spacer(Modifier.width(6.dp))
                                    Text("Star on GitHub")
                                }
                            }
                        }
                    }
                }

                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.4f))

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        repeat(totalSteps) { idx ->
                            Box(
                                modifier = Modifier
                                    .size(8.dp)
                                    .clip(CircleShape)
                                    .background(
                                        if (idx == step) MaterialTheme.colorScheme.primary
                                        else MaterialTheme.colorScheme.outlineVariant
                                    )
                            )
                        }
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        if (step > 0) {
                            TextButton(onClick = { step -= 1 }) { Text("Back") }
                        }
                        if (step < totalSteps - 1) {
                            Button(onClick = { step += 1 }) { Text("Continue") }
                        } else if (step == 1) {
                            Button(onClick = { onComplete(false) }) { Text("Get Started") }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun OnboardingInfoRow(
    icon: ImageVector,
    title: String,
    detail: String
) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.Top
    ) {
        Icon(
            icon,
            contentDescription = null,
            tint = MaterialTheme.colorScheme.primary,
            modifier = Modifier.size(22.dp).padding(top = 2.dp)
        )
        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(title, style = MaterialTheme.typography.titleSmall)
            Text(
                detail,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant
            )
        }
    }
}
