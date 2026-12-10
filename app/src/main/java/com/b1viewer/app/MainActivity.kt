package com.b1viewer.app

import android.Manifest
import android.app.AlertDialog
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.provider.OpenableColumns
import android.provider.Settings
import android.view.View
import android.view.inputmethod.EditorInfo
import android.widget.*
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.RecyclerView
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.util.concurrent.Executors

class MainActivity : AppCompatActivity() {

    private val executor = Executors.newSingleThreadExecutor()

    private lateinit var btnBrowseMode: Button
    private lateinit var tvCurrentPath: TextView
    private lateinit var layoutSearch: LinearLayout
    private lateinit var etSearch: EditText
    private lateinit var btnSearch: Button
    private lateinit var btnClearSearch: Button
    private lateinit var tvSearchBanner: TextView
    private lateinit var layoutArchiveActions: View
    private lateinit var progressBar: ProgressBar
    private lateinit var recyclerView: RecyclerView
    private lateinit var tvStatus: TextView

    private lateinit var adapter: RowAdapter

    private var currentDir: File = Environment.getExternalStorageDirectory()
    private var currentArchivePath: String? = null
    private var inArchiveMode: Boolean = false
    private var allEntries: List<B1EntryItem> = emptyList()

    // Picker to add external file(s) into the currently open .b1 archive
    private val addFilesLauncher = registerForActivityResult(
        ActivityResultContracts.OpenMultipleDocuments()
    ) { uris ->
        if (uris.isNullOrEmpty()) return@registerForActivityResult
        addUrisToCurrentArchive(uris)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_main)

        btnBrowseMode = findViewById(R.id.btnBrowseMode)
        tvCurrentPath = findViewById(R.id.tvCurrentPath)
        layoutSearch = findViewById(R.id.layoutSearch)
        etSearch = findViewById(R.id.etSearch)
        btnSearch = findViewById(R.id.btnSearch)
        btnClearSearch = findViewById(R.id.btnClearSearch)
        tvSearchBanner = findViewById(R.id.tvSearchBanner)
        layoutArchiveActions = findViewById(R.id.layoutArchiveActions)
        progressBar = findViewById(R.id.progressBar)
        recyclerView = findViewById(R.id.recyclerView)
        tvStatus = findViewById(R.id.tvStatus)

        adapter = RowAdapter(
            onFsClick = { fsItem ->
                if (fsItem.file.isDirectory) {
                    loadDirectory(fsItem.file)
                } else if (fsItem.file.name.endsWith(".b1", ignoreCase = true)) {
                    openB1Archive(fsItem.file.absolutePath)
                } else {
                    Toast.makeText(this, "Chỉ mở file .b1", Toast.LENGTH_SHORT).show()
                }
            },
            onEntryToggle = { _, _ ->
                updateSelectionStatus()
            }
        )

        recyclerView.layoutManager = LinearLayoutManager(this)
        recyclerView.adapter = adapter

        setupListeners()
        ensureStoragePermission()

        // Handle .b1 opened via default file association
        if (!handleIncomingIntent(intent)) {
            loadDirectory(currentDir)
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleIncomingIntent(intent)
    }

    private fun setupListeners() {
        btnBrowseMode.setOnClickListener {
            if (inArchiveMode) {
                showBrowserMode()
            } else if (currentArchivePath != null) {
                showArchiveMode()
            } else {
                loadDirectory(Environment.getExternalStorageDirectory())
            }
        }

        btnSearch.setOnClickListener { performSearch() }
        etSearch.setOnEditorActionListener { _, actionId, _ ->
            if (actionId == EditorInfo.IME_ACTION_SEARCH) {
                performSearch()
                true
            } else false
        }

        btnClearSearch.setOnClickListener { clearPersistentSearch() }

        findViewById<Button>(R.id.btnExtractHere).setOnClickListener {
            val arc = currentArchivePath ?: return@setOnClickListener
            val parentDir = File(arc).parentFile?.absolutePath ?: currentDir.absolutePath
            extractToFolder(parentDir)
        }

        findViewById<Button>(R.id.btnExtractTo).setOnClickListener {
            showFolderPickerDialog { targetDir ->
                extractToFolder(targetDir.absolutePath)
            }
        }

        findViewById<Button>(R.id.btnAddFiles).setOnClickListener {
            addFilesLauncher.launch(arrayOf("*/*"))
        }

        findViewById<Button>(R.id.btnDeleteSelected).setOnClickListener {
            deleteSelectedEntries()
        }
    }

    private fun ensureStoragePermission() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            if (!Environment.isExternalStorageManager()) {
                try {
                    val i = Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION)
                    i.data = Uri.parse("package:$packageName")
                    startActivity(i)
                } catch (_: Exception) {
                    startActivity(Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION))
                }
            }
        } else {
            val perms = arrayOf(
                Manifest.permission.READ_EXTERNAL_STORAGE,
                Manifest.permission.WRITE_EXTERNAL_STORAGE
            )
            if (perms.any { ContextCompat.checkSelfPermission(this, it) != PackageManager.PERMISSION_GRANTED }) {
                ActivityCompat.requestPermissions(this, perms, 1001)
            }
        }
    }

    private fun handleIncomingIntent(intent: Intent?): Boolean {
        if (intent?.action != Intent.ACTION_VIEW) return false
        val uri = intent.data ?: return false
        if (uri.scheme == "file" && uri.path != null) {
            openB1Archive(uri.path!!)
            return true
        }
        // For content:// URIs, copy to cache so Rust can seek & stream fast
        setBusy(true, "Đang mở file .b1 từ ứng dụng ngoài...")
        executor.execute {
            try {
                val name = queryDisplayName(uri) ?: "external.b1"
                val dest = File(cacheDir, name)
                contentResolver.openInputStream(uri)?.use { input ->
                    FileOutputStream(dest).use { output ->
                        input.copyTo(output, 65536)
                    }
                }
                runOnUiThread { openB1Archive(dest.absolutePath) }
            } catch (e: Exception) {
                runOnUiThread {
                    setBusy(false, "Lỗi mở URI: ${e.message}")
                    loadDirectory(currentDir)
                }
            }
        }
        return true
    }

    private fun queryDisplayName(uri: Uri): String? {
        contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
            if (c.moveToFirst()) return c.getString(0)
        }
        return null
    }

    private fun loadDirectory(dir: File) {
        inArchiveMode = false
        currentDir = dir
        layoutSearch.visibility = View.GONE
        tvSearchBanner.visibility = View.GONE
        layoutArchiveActions.visibility = View.GONE
        btnBrowseMode.text = if (currentArchivePath != null) "Archive" else "Root"
        tvCurrentPath.text = dir.absolutePath

        val list = ArrayList<RowItem>()
        dir.parentFile?.let { list.add(RowItem.FsFile(it, isParent = true)) }

        val children = dir.listFiles()?.sortedWith(
            compareBy<File> { !it.isDirectory }.thenBy { it.name.lowercase() }
        ) ?: emptyList()

        for (f in children) {
            list.add(RowItem.FsFile(f))
        }
        adapter.submitList(list, clearSelection = true)
        tvStatus.text = "${children.size} mục trong ${dir.name}"
    }

    private fun showBrowserMode() {
        loadDirectory(currentDir)
    }

    private fun showArchiveMode() {
        inArchiveMode = true
        layoutSearch.visibility = View.VISIBLE
        layoutArchiveActions.visibility = View.VISIBLE
        btnBrowseMode.text = "Browser"
        tvCurrentPath.text = currentArchivePath ?: ""

        // Restore persistent search state from Rust!
        executor.execute {
            val raw = B1Core.nativeGetSearchState()
            val obj = JSONObject(raw)
            runOnUiThread {
                if (obj.optBoolean("ok")) {
                    val data = obj.getJSONObject("data")
                    val active = data.getBoolean("active")
                    if (active) {
                        val q = data.getString("query")
                        val res = JsonParser.parseEntries(data.getJSONArray("results"))
                        applySearchUi(q, res)
                    } else {
                        tvSearchBanner.visibility = View.GONE
                        btnClearSearch.visibility = View.GONE
                        adapter.submitList(allEntries.map { RowItem.ArchiveEntry(it) })
                        updateSelectionStatus()
                    }
                }
            }
        }
    }

    private fun openB1Archive(path: String) {
        setBusy(true, "Đang đọc chỉ mục .b1 (streaming)...")
        executor.execute {
            val raw = B1Core.nativeOpenArchive(path)
            val obj = JSONObject(raw)
            runOnUiThread {
                setBusy(false)
                if (!obj.optBoolean("ok")) {
                    val err = obj.optString("error", "Lỗi đọc file .b1")
                    tvStatus.text = err
                    Toast.makeText(this, err, Toast.LENGTH_LONG).show()
                    return@runOnUiThread
                }
                val data = obj.getJSONObject("data")
                currentArchivePath = data.getString("archive_path")
                allEntries = JsonParser.parseEntries(data.getJSONArray("entries"))
                etSearch.setText("")
                tvSearchBanner.visibility = View.GONE
                btnClearSearch.visibility = View.GONE

                inArchiveMode = true
                layoutSearch.visibility = View.VISIBLE
                layoutArchiveActions.visibility = View.VISIBLE
                btnBrowseMode.text = "Browser"
                tvCurrentPath.text = currentArchivePath

                adapter.submitList(allEntries.map { RowItem.ArchiveEntry(it) }, clearSelection = true)
                val sizeStr = JsonParser.formatBytes(data.getLong("file_size"))
                tvStatus.text = "Đã mở: ${allEntries.size} file • $sizeStr"
            }
        }
    }

    private fun performSearch() {
        val q = etSearch.text.toString().trim()
        if (q.isEmpty()) return
        setBusy(true, "Đang tìm \"$q\"...")
        executor.execute {
            val raw = B1Core.nativeSearch(q)
            val obj = JSONObject(raw)
            runOnUiThread {
                setBusy(false)
                if (obj.optBoolean("ok")) {
                    val data = obj.getJSONObject("data")
                    val res = JsonParser.parseEntries(data.getJSONArray("results"))
                    applySearchUi(data.getString("query"), res)
                }
            }
        }
    }

    private fun applySearchUi(query: String, results: List<B1EntryItem>) {
        etSearch.setText(query)
        btnClearSearch.visibility = View.VISIBLE
        tvSearchBanner.visibility = View.VISIBLE
        tvSearchBanner.text = "Đang giữ kết quả tìm kiếm \"$query\" (${results.size} file) — bấm 'Xoá list' hoặc mở .b1 khác để xoá"
        adapter.submitList(results.map { RowItem.ArchiveEntry(it) }, clearSelection = false)
        tvStatus.text = "Tìm thấy ${results.size} kết quả"
    }

    private fun clearPersistentSearch() {
        executor.execute {
            val raw = B1Core.nativeClearSearch()
            val obj = JSONObject(raw)
            runOnUiThread {
                etSearch.setText("")
                tvSearchBanner.visibility = View.GONE
                btnClearSearch.visibility = View.GONE
                if (obj.optBoolean("ok")) {
                    allEntries = JsonParser.parseEntries(obj.getJSONArray("data"))
                    adapter.submitList(allEntries.map { RowItem.ArchiveEntry(it) }, clearSelection = true)
                    tvStatus.text = "Đã xoá list tìm kiếm • ${allEntries.size} file"
                }
            }
        }
    }

    private fun extractToFolder(destDir: String) {
        val idsJson = JSONArray(adapter.selectedIds.toList()).toString()
        val label = if (adapter.selectedIds.isEmpty()) "toàn bộ" else "${adapter.selectedIds.size} file"
        setBusy(true, "Đang giải nén $label vào $destDir...")
        executor.execute {
            val raw = B1Core.nativeExtract(destDir, idsJson)
            val obj = JSONObject(raw)
            runOnUiThread {
                setBusy(false)
                if (obj.optBoolean("ok")) {
                    val count = obj.getInt("data")
                    tvStatus.text = "Đã giải nén $count mục vào $destDir"
                    Toast.makeText(this, "Giải nén xong $count mục!", Toast.LENGTH_SHORT).show()
                } else {
                    val err = obj.optString("error", "Lỗi giải nén")
                    tvStatus.text = err
                    Toast.makeText(this, err, Toast.LENGTH_LONG).show()
                }
            }
        }
    }

    private fun addUrisToCurrentArchive(uris: List<Uri>) {
        setBusy(true, "Đang thêm ${uris.size} file vào .b1...")
        executor.execute {
            try {
                val staged = ArrayList<String>()
                val stageDir = File(cacheDir, "add_stage").apply { mkdirs() }
                for (uri in uris) {
                    val name = queryDisplayName(uri) ?: "added_${System.currentTimeMillis()}"
                    val f = File(stageDir, name)
                    contentResolver.openInputStream(uri)?.use { inp ->
                        FileOutputStream(f).use { out -> inp.copyTo(out, 65536) }
                    }
                    staged.add(f.absolutePath)
                }
                val raw = B1Core.nativeAddFiles(JSONArray(staged).toString(), true)
                stageDir.deleteRecursively()
                val obj = JSONObject(raw)
                runOnUiThread {
                    setBusy(false)
                    if (obj.optBoolean("ok")) {
                        val data = obj.getJSONObject("data")
                        allEntries = JsonParser.parseEntries(data.getJSONArray("entries"))
                        showArchiveMode()
                        Toast.makeText(this, "Đã thêm ${staged.size} file vào .b1!", Toast.LENGTH_SHORT).show()
                    } else {
                        Toast.makeText(this, obj.optString("error"), Toast.LENGTH_LONG).show()
                    }
                }
            } catch (e: Exception) {
                runOnUiThread {
                    setBusy(false)
                    Toast.makeText(this, "Lỗi thêm file: ${e.message}", Toast.LENGTH_LONG).show()
                }
            }
        }
    }

    private fun deleteSelectedEntries() {
        if (adapter.selectedIds.isEmpty()) {
            Toast.makeText(this, "Hãy chọn ít nhất 1 file để xoá", Toast.LENGTH_SHORT).show()
            return
        }
        val ids = adapter.selectedIds.toList()
        AlertDialog.Builder(this)
            .setTitle("Xoá khỏi .b1")
            .setMessage("Xoá ${ids.size} mục đã chọn khỏi file .b1?")
            .setPositiveButton("Xoá") { _, _ ->
                setBusy(true, "Đang xoá ${ids.size} mục khỏi .b1...")
                executor.execute {
                    val raw = B1Core.nativeDeleteEntries(JSONArray(ids).toString())
                    val obj = JSONObject(raw)
                    runOnUiThread {
                        setBusy(false)
                        if (obj.optBoolean("ok")) {
                            val data = obj.getJSONObject("data")
                            allEntries = JsonParser.parseEntries(data.getJSONArray("entries"))
                            adapter.selectedIds.clear()
                            showArchiveMode()
                            Toast.makeText(this, "Đã xoá ${ids.size} mục!", Toast.LENGTH_SHORT).show()
                        } else {
                            Toast.makeText(this, obj.optString("error"), Toast.LENGTH_LONG).show()
                        }
                    }
                }
            }
            .setNegativeButton("Huỷ", null)
            .show()
    }

    private fun showFolderPickerDialog(onSelected: (File) -> Unit) {
        val input = EditText(this).apply {
            setText(currentDir.absolutePath)
            hint = "/storage/emulated/0/Download/extracted"
        }
        AlertDialog.Builder(this)
            .setTitle("Extract To (Nhập đường dẫn thư mục)")
            .setView(input)
            .setPositiveButton("Giải nén") { _, _ ->
                val path = input.text.toString().trim()
                if (path.isNotEmpty()) onSelected(File(path))
            }
            .setNegativeButton("Huỷ", null)
            .show()
    }

    private fun updateSelectionStatus() {
        val sel = adapter.selectedIds.size
        tvStatus.text = if (sel > 0) "Đã chọn $sel mục" else "${allEntries.size} mục trong archive"
    }

    private fun setBusy(busy: Boolean, msg: String? = null) {
        progressBar.visibility = if (busy) View.VISIBLE else View.GONE
        if (msg != null) tvStatus.text = msg
    }
}
