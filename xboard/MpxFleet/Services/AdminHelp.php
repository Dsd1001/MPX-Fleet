<?php

namespace Plugin\MpxFleet\Services;

use Illuminate\Support\Collection;

class AdminHelp
{
    /** One page of rows, as the admin page asks for it. */
    public static function page(Collection $rows, $request, array $searchable): array
    {
        if (($search = mb_strtolower(trim((string) $request->input('search')))) !== '') {
            $rows = $rows->filter(fn($r) => collect($searchable)->contains(fn($k) => str_contains(mb_strtolower((string) $r[$k]), $search)));
        }
        if ($field = $request->input('sort_field')) {
            $rows = $rows->sortBy($field, SORT_NATURAL, $request->input('sort_order') === 'desc');
        }
        [$page, $size] = self::size($request);
        return ['data' => $rows->slice(($page - 1) * $size, $size)->values(), 'total' => $rows->count()];
    }

    public static function size($request): array
    {
        return [max(1, (int) $request->input('current', 1)), min(200, max(1, (int) $request->input('pageSize', 20)))];
    }

    public static function names(?array $ids, array $known, string $none): string
    {
        return empty($ids) ? $none : implode('、', array_map(fn($i) => $known[$i] ?? "#$i（已删除）", $ids));
    }

    /** The switches as the form shows them. */
    public static function switches(?array $ids, array $groups): array
    {
        $out = [];
        foreach (array_keys($groups) as $id) {
            $out["group_$id"] = empty($ids) || in_array($id, $ids, true);
        }
        return $out;
    }
}
