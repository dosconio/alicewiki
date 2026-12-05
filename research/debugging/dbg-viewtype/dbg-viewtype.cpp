//
#include <c/stdinc.h>
#include <cpp/Format/Debug/DWARF.hpp>
#include <c/file.h>
#include <c/consio.h>
#include <c/format/ELF.h>
#include <c/ustring.h>
#undef _ASM
#include <stddef.h>
#include <stdio.h>
#include <string>
#include <unordered_map>
#include <vector>

// System V ABI section tables; ELF constants and layouts come from Unisym's ELF.h.
class DebugSectionInput final : public uni::DwarfInputInterface {
	struct Section {
		uint64 Name, Type, Flags, Offset, Size, Link;
	};
	uni::HostFile File;
	uint64 FileSize = 0;
	uint64 TableOffset = 0;
	uint64 EntrySize = 0;
	bool Image64 = false;
	bool LittleEndian = true;
	const char* Error = nullptr;
	Section DebugSections[static_cast<unsigned>(uni::DwarfSectionKind::Count)] {};
	bool Present[static_cast<unsigned>(uni::DwarfSectionKind::Count)] {};
	std::vector<byte> Bytes[static_cast<unsigned>(uni::DwarfSectionKind::Count)];

	bool Fail(const char* message) { Error = message; return false; }
	bool Read(uint64 offset, void* destination, uint64 size)
	{
		if (offset > FileSize || size > FileSize - offset ||
			offset > static_cast<stduint>(-1) || size > static_cast<stduint>(-1))
			return Fail("ELF data extends beyond the file or host address space");
		return File.Read(static_cast<stduint>(offset), destination, static_cast<stduint>(size)) ||
			Fail("Cannot read ELF input");
	}
	uint64 Number(const byte* data, stduint offset32, stduint offset64,
		uint8 width32, uint8 width64) const
	{
		stduint offset = Image64 ? offset64 : offset32;
		uint8 width = Image64 ? width64 : width32;
		uint64 result = 0;
		for (unsigned index = 0; index < width; ++index) {
			unsigned shift = LittleEndian ? index * 8 : (width - 1 - index) * 8;
			result |= static_cast<uint64>(data[offset + index]) << shift;
		}
		return result;
	}
	bool ReadHeader(uint64 index, Section& section)
	{
		byte data[sizeof(Elf64_Shdr)] {};
		if (index > (UINT64_MAX - TableOffset) / EntrySize ||
			!Read(TableOffset + index * EntrySize, data, Image64 ? sizeof(Elf64_Shdr) : sizeof(Elf32_Shdr)))
			return false;
		section.Name = Number(data, offsetof(Elf32_Shdr, sh_name), offsetof(Elf64_Shdr, sh_name), 4, 4);
		section.Type = Number(data, offsetof(Elf32_Shdr, sh_type), offsetof(Elf64_Shdr, sh_type), 4, 4);
		section.Flags = Number(data, offsetof(Elf32_Shdr, sh_flags), offsetof(Elf64_Shdr, sh_flags), 4, 8);
		section.Offset = Number(data, offsetof(Elf32_Shdr, sh_offset), offsetof(Elf64_Shdr, sh_offset), 4, 8);
		section.Size = Number(data, offsetof(Elf32_Shdr, sh_size), offsetof(Elf64_Shdr, sh_size), 4, 8);
		section.Link = Number(data, offsetof(Elf32_Shdr, sh_link), offsetof(Elf64_Shdr, sh_link), 4, 4);
		return true;
	}

public:
	explicit DebugSectionInput(const char* path) : File(path, uni::FileOpenType::Read) {}
	const char* getError() const { return Error ? Error : "Unknown input error"; }
	bool getLittleEndian() const { return LittleEndian; }

	bool Initialize()
	{
		if (!File || !File.getSize(FileSize)) return Fail("Cannot open input file or read its size");
		byte header[sizeof(Elf64_Ehdr)] {};
		if (!Read(0, header, EI_NIDENT)) return false;
		if (header[EI_MAG0] != ELFMAG0 || header[EI_MAG1] != ELFMAG1 ||
			header[EI_MAG2] != ELFMAG2 || header[EI_MAG3] != ELFMAG3)
			return Fail("This input adapter requires an ELF executable or shared object");
		if ((header[EI_CLASS] != ELFCLASS32 && header[EI_CLASS] != ELFCLASS64) ||
			(header[EI_DATA] != ELFDATA2LSB && header[EI_DATA] != ELFDATA2MSB) ||
			header[EI_VERSION] != EV_CURRENT)
			return Fail("Unsupported ELF identification");
		Image64 = header[EI_CLASS] == ELFCLASS64;
		LittleEndian = header[EI_DATA] == ELFDATA2LSB;
		if (!Read(0, header, Image64 ? sizeof(Elf64_Ehdr) : sizeof(Elf32_Ehdr))) return false;
		uint64 type = Number(header, offsetof(Elf32_Ehdr, e_type), offsetof(Elf64_Ehdr, e_type), 2, 2);
		if (type != ET_EXEC && type != ET_DYN)
			return Fail("Link the input first: relocatable-object debug relocations are not supported");
		TableOffset = Number(header, offsetof(Elf32_Ehdr, e_shoff), offsetof(Elf64_Ehdr, e_shoff), 4, 8);
		EntrySize = Number(header, offsetof(Elf32_Ehdr, e_shentsize), offsetof(Elf64_Ehdr, e_shentsize), 2, 2);
		uint64 count = Number(header, offsetof(Elf32_Ehdr, e_shnum), offsetof(Elf64_Ehdr, e_shnum), 2, 2);
		uint64 names_index = Number(header, offsetof(Elf32_Ehdr, e_shstrndx), offsetof(Elf64_Ehdr, e_shstrndx), 2, 2);
		if (!TableOffset || EntrySize < (Image64 ? sizeof(Elf64_Shdr) : sizeof(Elf32_Shdr)))
			return Fail("Missing or invalid ELF section table");
		Section zero;
		if (!ReadHeader(0, zero)) return false;
		if (!count) count = zero.Size;
		// SHN_XINDEX = 0xffff, SHF_COMPRESSED = 1 << 11 (System V ABI; glibc elf.h).
		if (names_index == 0xffff) names_index = zero.Link;
		if (TableOffset > FileSize || count > (FileSize - TableOffset) / EntrySize ||
			!names_index || names_index >= count)
			return Fail("Invalid ELF section count or name-table index");
		Section names_header;
		if (!ReadHeader(names_index, names_header)) return false;
		if (names_header.Type != SHT_STRTAB || !names_header.Size ||
			names_header.Size > static_cast<stduint>(-1) || names_header.Size > FileSize)
			return Fail("Invalid ELF section-name table");
		std::vector<byte> names(static_cast<stduint>(names_header.Size));
		if (!Read(names_header.Offset, names.data(), names_header.Size)) return false;
		const char* section_names[] = {
			".debug_aranges", ".debug_pubnames", ".debug_info", ".debug_abbrev",
			".debug_line", ".debug_frame", ".debug_loc", ".debug_str", ".debug_types"
		};
		static_assert(sizeof(section_names) / sizeof(section_names[0]) ==
			static_cast<unsigned>(uni::DwarfSectionKind::Count), "Update DWARF section names");
		for (uint64 index = 1; index < count; ++index) {
			Section section;
			if (!ReadHeader(index, section)) return false;
			if (section.Name >= names.size()) return Fail("Invalid ELF section-name offset");
			const char* name = reinterpret_cast<const char*>(names.data() + section.Name);
			uint64 end = section.Name;
			while (end < names.size() && names[static_cast<stduint>(end)]) ++end;
			if (end == names.size()) return Fail("Unterminated ELF section name");
			if (!StrCompareN(name, ".zdebug_", 8))
				return Fail("Compressed DWARF sections are not supported; decompress the input first");
			for (unsigned kind = 0; kind < static_cast<unsigned>(uni::DwarfSectionKind::Count); ++kind) {
				if (StrCompare(name, section_names[kind])) continue;
				if (Present[kind]) return Fail("Duplicate DWARF section");
				if (section.Type != SHT_PROGBITS || (section.Flags & (1U << 11)))
					return Fail("Unsupported or compressed DWARF section");
				if (section.Offset > FileSize || section.Size > FileSize - section.Offset ||
					section.Size > static_cast<stduint>(-1)) return Fail("Invalid DWARF section extent");
				DebugSections[kind] = section;
				Present[kind] = true;
			}
		}
		if (!Present[static_cast<unsigned>(uni::DwarfSectionKind::Info)] ||
			!DebugSections[static_cast<unsigned>(uni::DwarfSectionKind::Info)].Size)
			return Fail("No DWARF information present in input");
		return true;
	}

	uni::DwarfLookupResult GetSection(uni::DwarfSectionKind kind, uni::DwarfInputSection& section) override
	{
		unsigned index = static_cast<unsigned>(kind);
		if (index >= static_cast<unsigned>(uni::DwarfSectionKind::Count)) return uni::DwarfLookupResult::Error;
		if (!Present[index]) return uni::DwarfLookupResult::Absent;
		const Section& source = DebugSections[index];
		if (Bytes[index].empty() && source.Size) {
			Bytes[index].resize(static_cast<stduint>(source.Size));
			if (!Read(source.Offset, Bytes[index].data(), source.Size)) return uni::DwarfLookupResult::Error;
		}
		section = { Bytes[index].data(), source.Size };
		return uni::DwarfLookupResult::Success;
	}
};

using namespace uni;

struct DieInfo {
	uint64 tag = 0;
	std::string name;
	uint64 type_offset = 0;
	uint64 mem_offset = 0;
	uint64 byte_size = 0;
	uint64 addr = 0;
	uint64 parent_offset = 0;
	uint64 specification = 0;
	uint64 origin = 0;
	uint64 element_count = 0;
	std::vector<uint64> children;
	bool has_type = false;
	bool has_offset = false;
	bool has_size = false;
	bool has_addr = false;
	bool has_count = false;
	bool declaration = false;
	bool bitfield = false;
	uint8 resolution = 0;
};

// Offsets are section-global, so references across compilation units remain distinct.
std::unordered_map<uint64, DieInfo> die_map;
static const char* type_error = nullptr;

static bool CheckAttribute(DwarfLookupResult result, const DwarfDie& die, const char* name)
{
	if (result == DwarfLookupResult::Success || result == DwarfLookupResult::Absent) return true;
	if (result == DwarfLookupResult::Unsupported)
		fprintf(stderr, "Unsupported %s at DIE 0x%llx\n", name, static_cast<unsigned long long>(die.offset));
	return false;
}

static bool CollectDie(DwarfReader& reader, const DwarfDie& die)
{
	DieInfo info;
	info.tag = die.tag;
	info.parent_offset = die.parent_offset;
	const char* name;
	DwarfLookupResult result = reader.ReadString(die, DW_AT_name, name);
	if (!CheckAttribute(result, die, "name")) return false;
	if (result == DwarfLookupResult::Success) info.name = name;
	result = reader.ReadReference(die, DW_AT_type, info.type_offset);
	if (!CheckAttribute(result, die, "type reference")) return false;
	info.has_type = result == DwarfLookupResult::Success;
	result = reader.ReadReference(die, DW_AT_specification, info.specification);
	if (!CheckAttribute(result, die, "specification reference")) return false;
	result = reader.ReadReference(die, DW_AT_abstract_origin, info.origin);
	if (!CheckAttribute(result, die, "abstract-origin reference")) return false;
	result = reader.ReadUnsigned(die, DW_AT_byte_size, info.byte_size);
	if (!CheckAttribute(result, die, "byte size")) return false;
	info.has_size = result == DwarfLookupResult::Success;
	uint64 flag = 0;
	result = reader.ReadUnsigned(die, DW_AT_declaration, flag);
	if (!CheckAttribute(result, die, "declaration flag")) return false;
	info.declaration = flag != 0;
	if (die.tag == DW_TAG_member) {
		result = reader.ReadMemberOffset(die, info.mem_offset);
		if (result == DwarfLookupResult::Error) return false;
		info.has_offset = result == DwarfLookupResult::Success;
		if (result == DwarfLookupResult::Absent && die.parent_offset) {
			auto parent = die_map.find(die.parent_offset);
			if (parent != die_map.end() && parent->second.tag == DW_TAG_union_type)
				info.has_offset = true; // Union members start at offset zero.
		}
		uint64 bits = 0;
		result = reader.ReadUnsigned(die, DW_AT_bit_size, bits);
		if (!CheckAttribute(result, die, "bit size")) return false;
		info.bitfield = bits != 0;
	}
	if (die.tag == DW_TAG_variable) {
		result = reader.ReadStaticAddress(die, info.addr);
		if (result == DwarfLookupResult::Error) return false;
		// Register/frame-relative and optimized locations have no fixed static address.
		info.has_addr = result == DwarfLookupResult::Success;
	}
	if (die.tag == DW_TAG_subrange_type) {
		result = reader.ReadUnsigned(die, DW_AT_count, info.element_count);
		if (!CheckAttribute(result, die, "array count")) return false;
		info.has_count = result == DwarfLookupResult::Success;
		if (!info.has_count) {
			int64 lower = 0, upper;
			result = reader.ReadSigned(die, DW_AT_lower_bound, lower);
			if (!CheckAttribute(result, die, "array lower bound")) return false;
			result = reader.ReadSigned(die, DW_AT_upper_bound, upper);
			if (!CheckAttribute(result, die, "array upper bound")) return false;
			if (result == DwarfLookupResult::Success) {
				if (upper < lower) info.element_count = 0;
				else {
					uint64 difference = static_cast<uint64>(upper) - static_cast<uint64>(lower);
					if (difference == UINT64_MAX) { fprintf(stderr, "Array count overflow\n"); return false; }
					info.element_count = difference + 1;
				}
				info.has_count = true;
			}
		}
	}
	if (!die_map.emplace(die.offset, info).second) return false;
	if (die.parent_offset) die_map.at(die.parent_offset).children.push_back(die.offset);
	return true;
}

static bool ResolveInherited(uint64 offset, unsigned depth = 0)
{
	auto found = die_map.find(offset);
	if (found == die_map.end() || depth > 128) return false;
	DieInfo& info = found->second;
	if (info.resolution == 2) return true;
	if (info.resolution == 1) return false;
	info.resolution = 1;
	const uint64 references[] = { info.specification, info.origin };
	for (uint64 reference : references) {
		if (!reference) continue;
		if (!ResolveInherited(reference, depth + 1)) return false;
		const DieInfo& source = die_map.at(reference);
		if (info.name.empty()) info.name = source.name;
		if (!info.has_type && source.has_type) { info.type_offset = source.type_offset; info.has_type = true; }
		if (!info.has_size && source.has_size) { info.byte_size = source.byte_size; info.has_size = true; }
	}
	info.resolution = 2;
	return true;
}

static bool LoadDwarf(DwarfReader& reader)
{
	DwarfUnit unit;
	DwarfReadResult result;
	while ((result = reader.NextUnit(unit)) == DwarfReadResult::Success) {
		DwarfDie die;
		DwarfReadResult entry;
		while ((entry = reader.NextDie(die)) == DwarfReadResult::Success)
			if (!CollectDie(reader, die)) return false;
		if (entry == DwarfReadResult::Error) return false;
	}
	if (result == DwarfReadResult::Error) return false;
	for (auto& item : die_map) {
		if (!ResolveInherited(item.first)) {
			fprintf(stderr, "Invalid or cyclic inherited DIE reference at 0x%llx\n",
				static_cast<unsigned long long>(item.first));
			return false;
		}
		if (item.second.has_type && die_map.find(item.second.type_offset) == die_map.end()) {
			fprintf(stderr, "Unresolved type reference at DIE 0x%llx\n",
				static_cast<unsigned long long>(item.first));
			return false;
		}
	}
	return true;
}

std::string get_type_name(uint64 type_offset, unsigned depth = 0) {
	if (depth > 128) { type_error = "Cyclic or excessively nested type"; return "<invalid>"; }
	if (type_offset == 0) return "void";
	if (die_map.find(type_offset) == die_map.end()) { type_error = "Unresolved type reference"; return "<invalid>"; }

	DieInfo& tInfo = die_map[type_offset];

	if (tInfo.tag == DW_TAG_pointer_type) {
		return get_type_name(tInfo.type_offset, depth + 1) + "*";
	} else if (tInfo.tag == DW_TAG_const_type) {
		return "const " + get_type_name(tInfo.type_offset, depth + 1);
	} else if (tInfo.tag == DW_TAG_volatile_type) {  // <--- 新增这一段
		return "volatile " + get_type_name(tInfo.type_offset, depth + 1);
	} else if (tInfo.tag == DW_TAG_restrict_type) {
		return "restrict " + get_type_name(tInfo.type_offset, depth + 1);
	} else if (tInfo.tag == DW_TAG_reference_type || tInfo.tag == DW_TAG_rvalue_reference_type) {
		return get_type_name(tInfo.type_offset, depth + 1) + (tInfo.tag == DW_TAG_reference_type ? "&" : "&&");
	} else if (tInfo.tag == DW_TAG_typedef) {
		return tInfo.name; 
	} 
	// --- 新增：处理数组类型 ---
	else if (tInfo.tag == DW_TAG_array_type) {
		// 1. 获取它的基础元素类型 (例如 T)
		std::string base_name = get_type_name(tInfo.type_offset, depth + 1);
		std::string array_suffix = "";
		
		// 2. 遍历它的子节点，寻找 DW_TAG_subrange_type
		for (uint64 child_off : tInfo.children) {
			DieInfo& childInfo = die_map[child_off];
			if (childInfo.tag == DW_TAG_subrange_type) {
				if (childInfo.has_count) {
					// 数组大小 = 上界 + 1 (例如上界127，大小就是128)
					array_suffix += "[" + std::to_string(childInfo.element_count) + "]";
				} else {
					array_suffix += "[]";
				}
			}
		}
		return base_name + array_suffix;
	}
	// --- 新增：动态展开匿名结构体/联合体 ---
	else if (tInfo.tag == DW_TAG_structure_type || tInfo.tag == DW_TAG_union_type) {
		if (tInfo.name.empty()) {
			std::string inline_def = (tInfo.tag == DW_TAG_union_type) ? "union { " : "struct { ";
			// 遍历匿名结构体内部的成员
			for (uint64 child_off : tInfo.children) {
				DieInfo& memInfo = die_map[child_off];
				if (memInfo.tag == DW_TAG_member) {
					// 如果内部成员也没有名字，给个占位符
					std::string mem_name = memInfo.name.empty() ? "(anon)" : memInfo.name;
					inline_def += get_type_name(memInfo.type_offset, depth + 1) + " " + mem_name + "; ";
				}
			}
			inline_def += "}";
			return inline_def;
		}
		return tInfo.name; // 有名字的结构体直接返回名字
	}
	return tInfo.name.empty() ? "anonymous" : tInfo.name;
}

// 辅助函数：穿透 typedef 和 const，找到最底层的真实类型 DIE 偏移量
uint64 get_real_type(uint64 type_offset) {
	unsigned depth = 0;
	while (type_offset != 0 && die_map.find(type_offset) != die_map.end()) {
		if (++depth > 128) { type_error = "Cyclic or excessively nested type aliases"; return 0; }
		uint64 tag = die_map[type_offset].tag;
		if (tag == DW_TAG_typedef || tag == DW_TAG_const_type || tag == DW_TAG_volatile_type || tag == DW_TAG_restrict_type) {
			type_offset = die_map[type_offset].type_offset; // 继续往下找
		} else {
			break; // 找到实打实的 struct/union/base_type 了
		}
	}
	return type_offset;
}

// 递归展开结构体成员的引擎
void print_struct_members_recursively(OstreamTrait& out, uint64 struct_type_offset, uint64 base_offset, const std::string& parent_prefix, unsigned depth = 0) {
	if (depth > 128) { type_error = "Cyclic or excessively nested members"; return; }
	if (die_map.find(struct_type_offset) == die_map.end()) return;
	DieInfo& info = die_map[struct_type_offset];

	for (uint64 child_off : info.children) {
		DieInfo& memberInfo = die_map[child_off];
		if (memberInfo.tag == DW_TAG_member && !memberInfo.declaration) {
			if (memberInfo.bitfield || !memberInfo.has_offset || !memberInfo.has_type) {
				type_error = "Cannot represent bit-field or unknown member layout in the current text format";
				return;
			}
			if (memberInfo.mem_offset > UINT64_MAX - base_offset) { type_error = "Member offset overflow"; return; }
			
			// 1. 计算绝对偏移量 = 父基址 + 当前相对偏移
			uint64 abs_offset = base_offset + memberInfo.mem_offset;

			// 2. 拼接名称链
			std::string print_name;       // 当前行要显示的名字
			std::string next_prefix;      // 传给下一层的父前缀
			
			if (memberInfo.name.empty()) {
				print_name = "(anon)";
				next_prefix = parent_prefix; // 匿名节点不增加前缀，直接透传 (例如 a 还是叫 a)
			} else {
				// 如果有父前缀，拼成 t.field1 的形式
				print_name = parent_prefix.empty() ? memberInfo.name : parent_prefix + "." + memberInfo.name;
				next_prefix = print_name;
			}

			// 3. 打印当前成员节点本身
			std::string type_name = get_type_name(memberInfo.type_offset);
			if (type_error) return;
			out.OutFormat("\t%llu\t%s\t'%s'\n", static_cast<unsigned long long>(abs_offset),
				print_name.c_str(), type_name.c_str());
			// std::cout << "    " << std::left << std::setw(6) << abs_offset
			// 			<< std::setw(15) << print_name
			// 			<< get_type_name(memberInfo.type_offset) << "\n";

			// 4. 判断该成员是否是复合类型，如果是，继续递归展开！
			uint64 real_type_offset = get_real_type(memberInfo.type_offset);
			if (real_type_offset != 0 && die_map.find(real_type_offset) != die_map.end()) {
				uint64 type_tag = die_map[real_type_offset].tag;
				
				// ⚠️ 极度危险警告：只展开值类型的 struct/union，绝不能展开 pointer 指针类型，否则 T* 指向 T 会无限死循环！
				if (type_tag == DW_TAG_structure_type || type_tag == DW_TAG_union_type) {
					print_struct_members_recursively(out, real_type_offset, abs_offset, next_prefix, depth + 1);
					if (type_error) return;
				}
			}
		}
	}
}

static bool WriteTypes(OstreamTrait& output)
{
	for (const auto& item : die_map) {
		const DieInfo& info = item.second;
		if (info.tag != DW_TAG_structure_type || info.name.empty() || info.declaration) continue;
		if (!info.has_size) {
			fprintf(stderr, "Missing size for structure %s\n", info.name.c_str());
			return false;
		}
		output.OutFormat("%s\t%llu\n", info.name.c_str(), static_cast<unsigned long long>(info.byte_size));
		print_struct_members_recursively(output, item.first, 0, "");
		if (type_error) { fprintf(stderr, "%s\n", type_error); return false; }
	}
	return true;
}

static bool WriteVariables(OstreamTrait& output)
{
	for (const auto& item : die_map) {
		const DieInfo& info = item.second;
		if (info.tag != DW_TAG_variable || !info.has_addr || info.declaration) continue;
		if (!info.has_type) { fprintf(stderr, "Missing type for variable %s\n", info.name.c_str()); return false; }
		std::string name = get_type_name(info.type_offset);
		if (type_error) { fprintf(stderr, "%s\n", type_error); return false; }
		output.OutFormat("%s\t%llu\t'%s'\n", info.name.c_str(),
			static_cast<unsigned long long>(info.addr), name.c_str());
	}
	return true;
}

int main(int argc, char* argv[])
{
	if (argc < 2 || argc > 4) {
		fprintf(stderr, "Usage: dbg-viewtype <dwarf-file> [type-outfile] [var-outfile]\n");
		return 1;
	}
	DebugSectionInput input(argv[1]);
	if (!input.Initialize()) { fprintf(stderr, "%s\n", input.getError()); return 1; }
	DwarfReader reader;
	DwarfReadConfiguration configuration;
	configuration.little_endian = input.getLittleEndian();
	if (!reader.Initialize(input, configuration) || !LoadDwarf(reader)) {
		const DwarfReadDiagnostic& diagnostic = reader.getDiagnostic();
		if (diagnostic.code != DwarfReadError::None)
			fprintf(stderr, "DWARF section %u at 0x%llx: %s\n",
				static_cast<unsigned>(diagnostic.section),
				static_cast<unsigned long long>(diagnostic.offset), diagnostic.message);
		else fprintf(stderr, "Cannot extract DWARF type information\n");
		return 1;
	}
	if (argc > 2) {
		HostFile output(argv[2], FileOpenType::Write);
		if (!output) { fprintf(stderr, "Cannot create type output: %s\n", argv[2]); return 1; }
		if (!WriteTypes(output) || !output.Flush()) return 1;
	}
	else if (!WriteTypes(Console)) return 1;
	if (argc > 3) {
		HostFile output(argv[3], FileOpenType::Write);
		if (!output) { fprintf(stderr, "Cannot create variable output: %s\n", argv[3]); return 1; }
		if (!WriteVariables(output) || !output.Flush()) return 1;
	}
	else if (!WriteVariables(Console)) return 1;
	return 0;
}
