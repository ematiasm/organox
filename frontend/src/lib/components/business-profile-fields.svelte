<script lang="ts">
	import {
		BUSINESS_FIELD_SECTIONS,
		BUSINESS_FIELDS,
		type BusinessValues
	} from '$lib/business-profile-fields.ts';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import { t } from '$lib/i18n/index.svelte.ts';

	interface Props {
		values: BusinessValues;
		disabled?: boolean;
	}

	let { values = $bindable(), disabled = false }: Props = $props();
</script>

<div class="flex flex-col gap-6">
	{#each BUSINESS_FIELD_SECTIONS as section (section.id)}
		<div class="flex flex-col gap-4">
			<h3 class="text-sm font-semibold tracking-tight">{t(section.labelKey)}</h3>

			{#each BUSINESS_FIELDS.filter((field) => field.section === section.id) as field (field.key)}
				<div class="flex flex-col gap-1.5">
					<Label for="business-field-{field.key}">{t(field.labelKey)}</Label>
					<Input
						id="business-field-{field.key}"
						type={field.inputType}
						bind:value={values[field.key]}
						maxlength={field.maxLength}
						{disabled}
					/>
					{#if field.helperKey}
						<p class="text-xs text-muted-foreground">{t(field.helperKey)}</p>
					{/if}
				</div>
			{/each}
		</div>
	{/each}
</div>
