; Assemble with Microsoft IDxcAssembler::AssembleToContainer and validate with dxv.
; DXBC converter integer primitives return two values from a single operation.
target datalayout = "e-m:e-p:32:32-i1:32-i8:32-i16:32-i32:32-i64:64-f16:32-f32:32-f64:64-n8:16:32:64"
target triple = "dxil-ms-dx"

%dx.types.Handle = type { i8* }
%dx.types.ResRet.i32 = type { i32, i32, i32, i32, i32 }
%"class.StructuredBuffer<unsigned int>" = type { i32 }
%"class.RWStructuredBuffer<unsigned int>" = type { i32 }

%dx.types.twoi32 = type { i32, i32 }
%dx.types.i32c = type { i32, i1 }

define void @main() {
  %1 = call %dx.types.Handle @dx.op.createHandle(i32 57, i8 1, i32 0, i32 0, i1 false)
  %2 = call %dx.types.Handle @dx.op.createHandle(i32 57, i8 0, i32 0, i32 0, i1 false)
  %3 = call i32 @dx.op.flattenedThreadIdInGroup.i32(i32 96)
  %4 = call %dx.types.ResRet.i32 @dx.op.bufferLoad.i32(i32 68, %dx.types.Handle %2, i32 %3, i32 0)
  %5 = extractvalue %dx.types.ResRet.i32 %4, 0
  %a = mul i32 %5, 601782312
  %signed = call %dx.types.twoi32 @dx.op.binaryWithTwoOuts.i32(i32 41, i32 %a, i32 -101)
  %shi = extractvalue %dx.types.twoi32 %signed, 0
  %slo = extractvalue %dx.types.twoi32 %signed, 1
  %unsigned = call %dx.types.twoi32 @dx.op.binaryWithTwoOuts.i32(i32 42, i32 %a, i32 -101)
  %uhi = extractvalue %dx.types.twoi32 %unsigned, 0
  %ulo = extractvalue %dx.types.twoi32 %unsigned, 1
  %division = call %dx.types.twoi32 @dx.op.binaryWithTwoOuts.i32(i32 43, i32 %a, i32 31)
  %q = extractvalue %dx.types.twoi32 %division, 0
  %r = extractvalue %dx.types.twoi32 %division, 1
  %sum = call %dx.types.i32c @dx.op.binaryWithCarryOrBorrow.i32(i32 44, i32 %a, i32 -2147483648)
  %add = extractvalue %dx.types.i32c %sum, 0
  %carry = extractvalue %dx.types.i32c %sum, 1
  %diff = call %dx.types.i32c @dx.op.binaryWithCarryOrBorrow.i32(i32 45, i32 1342177280, i32 %a)
  %sub = extractvalue %dx.types.i32c %diff, 0
  %borrow = extractvalue %dx.types.i32c %diff, 1
  %s = xor i32 %shi, %slo
  %u = add i32 %uhi, %ulo
  %d = xor i32 %q, %r
  %high = sext i1 %borrow to i32
  %low = zext i1 %carry to i32
  %b = add i32 %high, %sub
  %c = xor i32 %low, %add
  %su = xor i32 %s, %u
  %bc = xor i32 %b, %c
  %t = add i32 %su, %bc
  %integer = xor i32 %t, %d
  %packed = or i32 %5, 1065353216
  %float = call float @dx.op.bitcastI32toF32(i32 126, i32 %packed)
  %bits = call i32 @dx.op.bitcastF32toI32(i32 127, float %float)
  %word = trunc i32 %5 to i16
  %small = or i16 %word, 15360
  %half = call half @dx.op.bitcastI16toF16(i32 124, i16 %small)
  %twice = fadd half %half, %half
  %half_bits = call i16 @dx.op.bitcastF16toI16(i32 125, half %twice)
  %wide = zext i16 %half_bits to i32
  %cast = xor i32 %wide, %bits
  %answer = xor i32 %integer, %cast
  call void @dx.op.bufferStore.i32(i32 69, %dx.types.Handle %1, i32 %3, i32 0, i32 %answer, i32 undef, i32 undef, i32 undef, i8 1)
  ret void
}

declare %dx.types.twoi32 @dx.op.binaryWithTwoOuts.i32(i32, i32, i32) #0
declare %dx.types.i32c @dx.op.binaryWithCarryOrBorrow.i32(i32, i32, i32) #0
declare float @dx.op.bitcastI32toF32(i32, i32) #0
declare i32 @dx.op.bitcastF32toI32(i32, float) #0
declare half @dx.op.bitcastI16toF16(i32, i16) #0
declare i16 @dx.op.bitcastF16toI16(i32, half) #0
declare i32 @dx.op.flattenedThreadIdInGroup.i32(i32) #0

declare %dx.types.Handle @dx.op.createHandle(i32, i8, i32, i32, i1) #1

declare void @dx.op.bufferStore.i32(i32, %dx.types.Handle, i32, i32, i32, i32, i32, i32, i8) #2

declare %dx.types.ResRet.i32 @dx.op.bufferLoad.i32(i32, %dx.types.Handle, i32, i32) #1

attributes #0 = { nounwind readnone }
attributes #1 = { nounwind readonly }
attributes #2 = { nounwind }

!dx.version = !{!1}
!dx.valver = !{!2}
!dx.shaderModel = !{!3}
!dx.resources = !{!4}
!dx.entryPoints = !{!10}

!1 = !{i32 1, i32 0}
!2 = !{i32 1, i32 10}
!3 = !{!"cs", i32 6, i32 0}
!4 = !{!5, !8, null, null}
!5 = !{!6}
!6 = !{i32 0, %"class.StructuredBuffer<unsigned int>"* undef, !"", i32 0, i32 0, i32 1, i32 12, i32 0, !7}
!7 = !{i32 1, i32 4}
!8 = !{!9}
!9 = !{i32 0, %"class.RWStructuredBuffer<unsigned int>"* undef, !"", i32 0, i32 0, i32 1, i32 12, i1 false, i1 false, i1 false, !7}
!10 = !{void ()* @main, !"main", null, !4, !11}
!11 = !{i32 0, i64 48, i32 4, !12}
!12 = !{i32 8, i32 1, i32 1}
