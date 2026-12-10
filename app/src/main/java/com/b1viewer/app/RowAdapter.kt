package com.b1viewer.app

import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.widget.CheckBox
import android.widget.TextView
import androidx.recyclerview.widget.RecyclerView

class RowAdapter(
    private val onFsClick: (RowItem.FsFile) -> Unit,
    private val onArchiveDirClick: (String) -> Unit,
    private val onArchiveUpClick: (String) -> Unit,
    private val onEntryToggle: (Long, Boolean) -> Unit
) : RecyclerView.Adapter<RowAdapter.VH>() {

    private var items: List<RowItem> = emptyList()
    val selectedIds = LinkedHashSet<Long>()

    fun submitList(newItems: List<RowItem>, clearSelection: Boolean = false) {
        items = newItems
        if (clearSelection) selectedIds.clear()
        notifyDataSetChanged()
    }

    class VH(v: View) : RecyclerView.ViewHolder(v) {
        val cb: CheckBox = v.findViewById(R.id.cbSelect)
        val title: TextView = v.findViewById(R.id.tvTitle)
        val subtitle: TextView = v.findViewById(R.id.tvSubtitle)
    }

    override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): VH {
        val v = LayoutInflater.from(parent.context).inflate(R.layout.item_row, parent, false)
        return VH(v)
    }

    override fun getItemCount(): Int = items.size

    override fun onBindViewHolder(holder: VH, position: Int) {
        when (val item = items[position]) {
            is RowItem.FsFile -> {
                holder.cb.visibility = View.GONE
                if (item.isParent) {
                    holder.title.text = ".. (Thư mục cha)"
                    holder.subtitle.text = item.file.absolutePath
                } else if (item.file.isDirectory) {
                    holder.title.text = "[DIR] ${item.file.name}"
                    holder.subtitle.text = "Thư mục"
                } else {
                    val isB1 = item.file.name.endsWith(".b1", ignoreCase = true)
                    holder.title.text = if (isB1) "[B1] ${item.file.name}" else item.file.name
                    holder.subtitle.text = JsonParser.formatBytes(item.file.length())
                }
                holder.itemView.setOnClickListener { onFsClick(item) }
            }
            is RowItem.ArchiveUpDir -> {
                holder.cb.visibility = View.GONE
                holder.title.text = ".. (Quay lại)"
                holder.subtitle.text = if (item.parentSubDir.isEmpty()) "Thư mục gốc .b1" else "/${item.parentSubDir}"
                holder.itemView.setOnClickListener { onArchiveUpClick(item.parentSubDir) }
            }
            is RowItem.ArchiveEntry -> {
                val e = item.entry
                holder.cb.visibility = View.VISIBLE
                holder.cb.setOnCheckedChangeListener(null)
                holder.cb.isChecked = selectedIds.contains(e.id)
                holder.title.text = if (e.isDir) "[DIR] ${item.displayName}" else item.displayName
                val comp = if (e.compression == 1) "LZMA" else "STORE"
                holder.subtitle.text = if (e.isDir) {
                    "Thư mục (chạm để mở)"
                } else {
                    "${JsonParser.formatBytes(e.uncompressedSize)} ($comp)"
                }
                holder.cb.setOnClickListener {
                    val checked = holder.cb.isChecked
                    if (checked) selectedIds.add(e.id) else selectedIds.remove(e.id)
                    onEntryToggle(e.id, checked)
                }
                holder.itemView.setOnClickListener {
                    if (e.isDir) {
                        onArchiveDirClick(e.path.trimEnd('/'))
                    } else {
                        val checked = !selectedIds.contains(e.id)
                        if (checked) selectedIds.add(e.id) else selectedIds.remove(e.id)
                        holder.cb.isChecked = checked
                        onEntryToggle(e.id, checked)
                    }
                }
            }
        }
    }
}
