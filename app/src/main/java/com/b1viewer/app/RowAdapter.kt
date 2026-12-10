package com.b1viewer.app

import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.widget.CheckBox
import android.widget.TextView
import androidx.recyclerview.widget.RecyclerView

class RowAdapter(
    private val onFsClick: (RowItem.FsFile) -> Unit,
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
            is RowItem.ArchiveEntry -> {
                val e = item.entry
                holder.cb.visibility = View.VISIBLE
                holder.cb.setOnCheckedChangeListener(null)
                holder.cb.isChecked = selectedIds.contains(e.id)
                holder.title.text = if (e.isDir) "[DIR] ${e.path}" else e.path
                val comp = if (e.compression == 1) "LZMA" else "STORE"
                holder.subtitle.text = if (e.isDir) {
                    "Folder"
                } else {
                    "${JsonParser.formatBytes(e.uncompressedSize)} (nén: ${JsonParser.formatBytes(e.compressedSize)} • $comp)"
                }
                val toggle = {
                    val checked = !selectedIds.contains(e.id)
                    if (checked) selectedIds.add(e.id) else selectedIds.remove(e.id)
                    holder.cb.isChecked = checked
                    onEntryToggle(e.id, checked)
                }
                holder.cb.setOnClickListener {
                    val checked = holder.cb.isChecked
                    if (checked) selectedIds.add(e.id) else selectedIds.remove(e.id)
                    onEntryToggle(e.id, checked)
                }
                holder.itemView.setOnClickListener { toggle() }
            }
        }
    }
}
