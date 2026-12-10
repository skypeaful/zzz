package com.b1viewer.app

import org.json.JSONArray
import java.io.File

data class B1EntryItem(
    val id: Long,
    val path: String,
    val isDir: Boolean,
    val uncompressedSize: Long,
    val compressedSize: Long,
    val compression: Int
)

sealed class RowItem {
    data class FsFile(val file: File, val isParent: Boolean = false) : RowItem()
    data class ArchiveUpDir(val parentSubDir: String) : RowItem()
    data class ArchiveEntry(val entry: B1EntryItem, val displayName: String = entry.path) : RowItem()
}

object JsonParser {
    fun parseEntries(arr: JSONArray): List<B1EntryItem> {
        val out = ArrayList<B1EntryItem>(arr.length())
        for (i in 0 until arr.length()) {
            val o = arr.getJSONObject(i)
            out.add(
                B1EntryItem(
                    id = o.getLong("id"),
                    path = o.getString("path"),
                    isDir = o.getBoolean("is_dir"),
                    uncompressedSize = o.getLong("uncompressed_size"),
                    compressedSize = o.getLong("compressed_size"),
                    compression = o.optInt("compression", 0)
                )
            )
        }
        return out
    }

    fun formatBytes(bytes: Long): String {
        if (bytes < 1024) return "$bytes B"
        val kb = bytes / 1024.0
        if (kb < 1024) return String.format("%.1f KB", kb)
        val mb = kb / 1024.0
        if (mb < 1024) return String.format("%.2f MB", mb)
        return String.format("%.2f GB", mb / 1024.0)
    }
}
